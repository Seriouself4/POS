use super::*;
use anyhow::ensure;
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Day {
    tickets: i64,
    lines: i64,
    cents: i64,
    payments: BTreeMap<String, i64>,
    cortes: i64,
    movements: i64,
    movement_cents: i64,
}
pub type Daily = BTreeMap<String, Day>;

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    code: String,
    source_sha256: String,
    captured_at: DateTime<Utc>,
    tickets: BTreeMap<i64, String>,
    cortes: BTreeMap<i64, String>,
    movements: BTreeMap<i64, String>,
    #[serde(default)]
    returned_abonos: BTreeMap<i64, String>,
    last_ticket: Option<i64>,
    last_corte: Option<i64>,
    #[serde(default)]
    stock_barcodes: std::collections::BTreeSet<String>,
    pub days: Daily,
}

fn fingerprint(value: &impl Serialize) -> Result<String> {
    Ok(pos_core::crypto::sha256_hex(&serde_json::to_vec(value)?))
}

fn insert(rows: &mut BTreeMap<i64, String>, id: i64, value: &impl Serialize) -> Result<()> {
    ensure!(
        rows.insert(id, fingerprint(value)?).is_none(),
        "duplicate legacy ID {id}"
    );
    Ok(())
}

impl Snapshot {
    pub fn new(s: &StoreExtract, source: &str) -> Result<Self> {
        let mut result = Self {
            code: s.store_code.clone(),
            source_sha256: source.to_owned(),
            captured_at: Utc::now(),
            tickets: BTreeMap::new(),
            cortes: BTreeMap::new(),
            movements: BTreeMap::new(),
            returned_abonos: BTreeMap::new(),
            last_ticket: s
                .sales_tickets
                .iter()
                .max_by_key(|t| (t.sold_at, t.legacy_ticket_id))
                .map(|t| t.legacy_ticket_id),
            last_corte: s
                .cortes
                .iter()
                .max_by_key(|c| (c.opened_at, c.legacy_corte_id))
                .map(|c| c.legacy_corte_id),
            stock_barcodes: s
                .products
                .iter()
                .filter(|p| p.stock_qty.is_some())
                .map(|p| p.barcode.trim().to_owned())
                .collect(),
            days: Daily::new(),
        };
        for t in &s.sales_tickets {
            insert(&mut result.tickets, t.legacy_ticket_id, t)?;
            let d = result
                .days
                .entry(t.sold_at.date_naive().to_string())
                .or_default();
            d.tickets += 1;
            d.lines += t.items.len() as i64;
            if t.status.eq_ignore_ascii_case("voided") {
                continue;
            }
            d.cents += t.total_cents.cents();
            for pm in &t.payments {
                *d.payments
                    .entry(normalize_payment_method(&pm.payment_method))
                    .or_default() += pm.amount_cents.cents();
            }
        }
        for c in &s.cortes {
            insert(&mut result.cortes, c.legacy_corte_id, c)?;
            result
                .days
                .entry(c.opened_at.date_naive().to_string())
                .or_default()
                .cortes += 1;
        }
        for m in &s.cash_movements {
            insert(&mut result.movements, m.legacy_movement_id, m)?;
            let d = result
                .days
                .entry(m.created_at.date_naive().to_string())
                .or_default();
            d.movements += 1;
            d.movement_cents += m.amount_cents.cents().max(0);
        }
        for a in &s.returned_abonos {
            insert(&mut result.returned_abonos, a.abono_id, a)?;
        }
        Ok(result)
    }

    pub fn compare(&self, s: &StoreExtract, next: &Snapshot) -> Result<()> {
        ensure!(self.code == s.store_code, "branch mapping mismatch");
        for (kind, baseline, current) in [
            ("ticket", &self.tickets, &next.tickets),
            ("corte", &self.cortes, &next.cortes),
            ("movement", &self.movements, &next.movements),
            ("returned abono", &self.returned_abonos, &next.returned_abonos),
        ] {
            for (id, digest) in baseline {
                ensure!(
                    current.get(id) == Some(digest),
                    "removed or changed {kind} {id}: review required"
                );
            }
        }
        ensure!(
            self.stock_barcodes.is_subset(&next.stock_barcodes),
            "missing baseline stock records: review required"
        );
        let mut seen = HashSet::new();
        for product in &s.products {
            ensure!(
                !product.barcode.trim().is_empty() && seen.insert(product.barcode.trim()),
                "missing or ambiguous barcode {}: review required",
                product.barcode
            );
            ensure!(
                !product.tracks_inventory || product.stock_qty.is_some(),
                "missing stock for barcode {}",
                product.barcode
            );
        }
        let last = s
            .cortes
            .iter()
            .max_by_key(|c| (c.opened_at, c.legacy_corte_id))
            .context("missing final corte")?;
        let close = last.closed_at.context("final corte is still open")?;
        ensure!(
            s.cortes.iter().all(|c| c
                .closed_at
                .is_some_and(|end| end >= c.opened_at && end <= close)),
            "unfinished or inconsistent corte: review required"
        );
        ensure!(
            s.sales_tickets.iter().all(|t| t.sold_at <= close)
                && s.cash_movements.iter().all(|m| m.created_at <= close),
            "transactions after final corte"
        );
        for t in &s.sales_tickets {
            if self.tickets.contains_key(&t.legacy_ticket_id) {
                continue;
            }
            ensure!(
                t.returned_items.is_empty(),
                "ticket {} has returned/refunded items: review required",
                t.legacy_ticket_id
            );
            ensure!(
                t.status == "completed"
                    && t.total_cents.cents() >= 0
                    && !t.items.is_empty()
                    && !t.payments.is_empty()
                    && t.payments.iter().all(|p| p.amount_cents.cents() >= 0)
                    && t.items
                        .iter()
                        .all(|i| i.quantity > 0 && i.line_total_cents.cents() >= 0),
                "ticket {} cancelled, incomplete or refunded: review required",
                t.legacy_ticket_id
            );
            ensure!(
                t.items
                    .iter()
                    .map(|line| i128::from(line.line_total_cents.cents()))
                    .sum::<i128>()
                    == i128::from(t.total_cents.cents()),
                "ticket {} line variance: review refunds and discounts",
                t.legacy_ticket_id
            );
            ensure!(
                t.payments
                    .iter()
                    .map(|p| i128::from(p.amount_cents.cents()))
                    .sum::<i128>()
                    == i128::from(t.total_cents.cents()),
                "ticket {} payment variance",
                t.legacy_ticket_id
            );
        }
        for m in &s.cash_movements {
            if self.movements.contains_key(&m.legacy_movement_id) {
                continue;
            }
            ensure!(
                m.amount_cents.cents() > 0
                    && matches!(
                        m.movement_type.as_str(),
                        "in" | "out" | "layaway_payment"
                    ),
                "movement {} has non-positive amount or refund/unknown type ({}): review required",
                m.legacy_movement_id,
                m.movement_type
            );
        }
        for a in &s.returned_abonos {
            ensure!(
                self.returned_abonos.contains_key(&a.abono_id),
                "returned or refunded abono {} ({} cents): review required",
                a.abono_id,
                a.amount_cents.cents()
            );
        }
        Ok(())
    }
}

pub async fn record_baseline(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    s: &StoreExtract,
    source: &str,
) -> Result<()> {
    record_baseline_with_mappings(tx, id, s, source, &BTreeMap::new(), &BTreeMap::new()).await
}

pub async fn record_baseline_with_mappings(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    s: &StoreExtract,
    source: &str,
    product_map: &BTreeMap<&str, Uuid>,
    scan_aliases: &BTreeMap<&str, Uuid>,
) -> Result<()> {
    let snapshot = Snapshot::new(s, source)?;
    sqlx::query(
        "INSERT INTO legacy_cutover (store_id,revision,status,evidence)
        SELECT id,0,CASE WHEN role='master' THEN 'reconciled' ELSE 'pending' END,$2
        FROM stores WHERE id=$1",
    )
    .bind(id)
    .bind(json!({"baseline":snapshot, "product_map":product_map, "scan_aliases":scan_aliases}))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    s: &StoreExtract,
    report: &mut ReconcileReport,
    source: &str,
    approval: Option<&str>,
) -> Result<Option<serde_json::Value>> {
    let row = sqlx::query(
        "SELECT status,revision,evidence FROM legacy_cutover WHERE store_id=$1 FOR UPDATE",
    )
    .bind(report.store_id)
    .fetch_optional(&mut **tx)
    .await?
    .context("missing verified legacy baseline")?;
    let status: String = row.get("status");
    ensure!(
        matches!(status.as_str(), "pending" | "reconciled"),
        "branch already live or not eligible"
    );
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sync_events WHERE origin_store_id=$1)
        OR EXISTS(SELECT 1 FROM sales_tickets WHERE store_id=$1 AND NOT is_readonly_archive)",
    )
    .bind(report.store_id)
    .fetch_one(&mut **tx)
    .await?;
    ensure!(!live, "branch already has POS activity");
    let revision: i64 = row.get("revision");
    let mut evidence: serde_json::Value = row.get("evidence");
    report.baseline_sha256 = evidence["baseline"]["source_sha256"]
        .as_str()
        .context("missing baseline digest")?
        .to_owned();
    report.source_sha256 = source.to_owned();
    let other: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM legacy_cutover WHERE store_id<>$1 AND
            (evidence->'baseline'->>'source_sha256'=$2 OR evidence->'final'->>'source_sha256'=$2))",
    )
    .bind(report.store_id)
    .bind(source)
    .fetch_one(&mut **tx)
    .await?;
    ensure!(!other, "file belongs to another branch");
    let previous: Snapshot = serde_json::from_value(
        evidence
            .get("final")
            .unwrap_or(&evidence["baseline"])
            .clone(),
    )?;
    if source != previous.source_sha256 {
        ensure!(
            !evidence["superseded"]
                .as_array()
                .is_some_and(|history| history.iter().any(|digest| digest == source)),
            "stale export: a newer branch snapshot has already been approved"
        );
    }
    let next = Snapshot::new(s, source)?;
    report.previous_ticket = previous.last_ticket;
    report.previous_corte = previous.last_corte;
    previous.compare(s, &next)?;
    verify_pg(tx, report.store_id, &previous.days).await?;

    let extract_digest = fingerprint(s)?;
    if status == "reconciled" && source == previous.source_sha256 {
        ensure!(
            evidence["extract_sha256"].as_str() == Some(extract_digest.as_str())
                && next.tickets == previous.tickets
                && next.cortes == previous.cortes
                && next.movements == previous.movements
                && next.returned_abonos == previous.returned_abonos,
            "source inconsistent with committed receipt"
        );
        report.approval = evidence["approval"]
            .as_str()
            .context("missing approval receipt")?
            .to_owned();
        report.archive_revision = revision;
        report.resumed = true;
    } else {
        let review = (report.store_id, revision, &previous, source, s);
        report.approval = if evidence.get("product_map").is_some() {
            fingerprint(&(review, &evidence["product_map"], &evidence["scan_aliases"]))?
        } else {
            fingerprint(&review)?
        };
    }
    if !report.dry_run {
        ensure!(
            approval == Some(&report.approval),
            "approval mismatch: review final export and branch again"
        );
    }
    report.baseline = previous.days;
    report.last_corte = next.last_corte;
    report.daily = next.days.clone();
    for (date, d) in &report.daily {
        let empty = Day::default();
        let old = report.baseline.get(date).unwrap_or(&empty);
        let gap = report.gap.entry(date.clone()).or_default();
        gap.tickets = d.tickets - old.tickets;
        gap.lines = d.lines - old.lines;
        gap.cents = d.cents - old.cents;
        gap.cortes = d.cortes - old.cortes;
        gap.movements = d.movements - old.movements;
        gap.movement_cents = d.movement_cents - old.movement_cents;
        for (method, amount) in &d.payments {
            gap.payments.insert(
                method.clone(),
                amount - old.payments.get(method).unwrap_or(&0),
            );
        }
    }
    if report.resumed {
        if let Some(committed) = evidence.get("gap") {
            report.gap = serde_json::from_value(committed.clone())?;
        }
        return Ok(None);
    }
    if source != previous.source_sha256 {
        if evidence.get("superseded").is_none() {
            evidence["superseded"] = json!([]);
        }
        evidence["superseded"]
            .as_array_mut()
            .context("invalid cutover history")?
            .push(json!(previous.source_sha256));
    }
    evidence["gap"] = json!(report.gap);
    evidence["extract_sha256"] = json!(extract_digest);
    evidence["final"] = json!(next);
    evidence["approval"] = json!(report.approval);
    Ok(Some(evidence))
}

// Compare the same business-day aggregates from both database engines.
const DAILY_SQL:&str="WITH activity AS (
 SELECT sold_at AS stamp,1 AS tickets,(SELECT COUNT(*) FROM sales_ticket_items i WHERE i.ticket_id=t.id) AS lines,
 CASE WHEN status='voided' THEN 0 ELSE total_cents END AS cents,
 '' AS method,0 AS paid,0 AS cortes,0 AS movements,0 AS movement_cents
 FROM sales_tickets t WHERE store_id=$1
 UNION ALL SELECT sold_at,0,0,0,p.payment_method,p.amount_cents,0,0,0 FROM sales_tickets t
 JOIN sales_mixed_payments p ON p.ticket_id=t.id WHERE store_id=$1 AND status<>'voided'
 UNION ALL SELECT opened_at,0,0,0,'',0,1,0,0 FROM cortes WHERE store_id=$1
 UNION ALL SELECT created_at,0,0,0,'',0,0,1,amount_cents FROM cash_movements WHERE store_id=$1)
 SELECT substr(CAST(stamp AS TEXT),1,10),method,CAST(SUM(tickets) AS BIGINT),CAST(SUM(lines) AS BIGINT),
 CAST(SUM(cents) AS BIGINT),CAST(SUM(paid) AS BIGINT),CAST(SUM(cortes) AS BIGINT),
 CAST(SUM(movements) AS BIGINT),CAST(SUM(movement_cents) AS BIGINT)
 FROM activity GROUP BY 1,2";

fn accumulate(days: &mut Daily, date: String, method: String, v: [i64; 7]) {
    let d = days.entry(date).or_default();
    d.tickets += v[0];
    d.lines += v[1];
    d.cents += v[2];
    if !method.is_empty() {
        d.payments.insert(method, v[3]);
    }
    d.cortes += v[4];
    d.movements += v[5];
    d.movement_cents += v[6];
}

pub async fn verify_pg(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    expected: &Daily,
) -> Result<()> {
    sqlx::query("SET LOCAL TIME ZONE 'UTC'")
        .execute(&mut **tx)
        .await?;
    let mut days = Daily::new();
    for row in sqlx::query(DAILY_SQL).bind(id).fetch_all(&mut **tx).await? {
        accumulate(
            &mut days,
            row.get(0),
            row.get(1),
            std::array::from_fn(|i| row.get(i + 2)),
        );
    }
    ensure!(
        &days == expected,
        "PostgreSQL daily variance, activation blocked"
    );
    Ok(())
}

pub fn verify_sqlite(conn: &Connection, id: Uuid, expected: &Daily) -> Result<()> {
    let mut days = Daily::new();
    let mut stmt = conn.prepare(DAILY_SQL)?;
    let mut rows = stmt.query([id.to_string()])?;
    while let Some(row) = rows.next()? {
        accumulate(
            &mut days,
            row.get(0)?,
            row.get(1)?,
            [
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ],
        );
    }
    ensure!(
        &days == expected,
        "SQLite daily variance, activation blocked"
    );
    Ok(())
}
