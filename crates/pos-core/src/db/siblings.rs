use std::collections::BTreeMap;

use rusqlite::{Connection, Result, Row};

use crate::catalog_normalize::siblings::{sibling_key, SiblingKey, Size};

#[derive(Debug, Clone, Copy)]
pub struct SiblingDetails<'a> {
    pub name: &'a str,
    pub category: &'a str,
    pub size: &'a str,
    pub color: &'a str,
    pub active: bool,
}

impl SiblingDetails<'_> {
    fn key(self) -> Option<SiblingKey> {
        if !self.active {
            return None;
        }
        sibling_key(self.name, self.category, self.size, self.color)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ProductSiblings {
    pub previous_id: Option<String>,
    pub next_id: Option<String>,
    pub color: String,
    pub same_color: Vec<String>,
    pub other_colors: Vec<(String, Vec<String>)>,
}

fn row_key(row: &Row<'_>) -> Result<Option<SiblingKey>> {
    Ok(SiblingDetails {
        name: &row.get::<_, String>(1)?,
        category: &row.get::<_, String>(2)?,
        size: &row.get::<_, String>(3)?,
        color: &row.get::<_, String>(4)?,
        active: true,
    }
    .key())
}

/// Compute against the caller's SQLite snapshot, including inside an apply transaction.
/// The draft replaces the saved primary only for matching, never for candidate rows.
pub fn product_siblings(
    conn: &Connection,
    product_id: &str,
    edited: Option<SiblingDetails<'_>>,
) -> Result<ProductSiblings> {
    const SELECT: &str = "SELECT p.id, p.name, coalesce(d.name, ''), coalesce(p.size, ''), coalesce(p.color, ''), p.is_active
        FROM products p LEFT JOIN departments d ON p.department_id = d.id";
    let primary = conn.query_row(&format!("{SELECT} WHERE p.id = ?1"), [product_id], |row| {
        if !row.get::<_, bool>(5)? {
            return Ok(None);
        }
        match edited {
            Some(details) => Ok(details.key()),
            None => row_key(row),
        }
    })?;
    let Some(primary) = primary else {
        return Ok(ProductSiblings::default());
    };

    let mut groups: BTreeMap<String, BTreeMap<Size, Option<String>>> = BTreeMap::new();
    let mut statement = conn.prepare(&format!("{SELECT} WHERE p.is_active = 1 AND p.id <> ?1"))?;
    let mut rows = statement.query([product_id])?;
    while let Some(row) = rows.next()? {
        let Some(candidate) = row_key(row)? else {
            continue;
        };
        if !primary.matches(&candidate)
            || (candidate.color == primary.color && candidate.size == primary.size)
        {
            continue;
        }
        // Legacy duplicates have no reliable tie-breaker. Skip the whole slot.
        groups
            .entry(candidate.color)
            .or_default()
            .entry(candidate.size)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(row.get(0)?));
    }
    let mut result = ProductSiblings {
        color: primary.color,
        ..Default::default()
    };
    for (color, sizes) in groups {
        if color == result.color {
            for (size, id) in sizes {
                let Some(id) = id else { continue };
                if size < primary.size {
                    result.previous_id = Some(id.clone());
                } else if result.next_id.is_none() {
                    result.next_id = Some(id.clone());
                }
                result.same_color.push(id);
            }
        } else {
            let ids: Vec<_> = sizes.into_values().flatten().collect();
            if !ids.is_empty() {
                result.other_colors.push((color, ids));
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_lookup_uses_active_unique_sizes_and_draft_department() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE departments(id TEXT, name TEXT);
            INSERT INTO departments VALUES ('a', 'Caballero > Bombacho'), ('b', 'Caballero > Moda'), ('c', 'Dama');
            CREATE TABLE products(id TEXT, name TEXT, department_id TEXT, size TEXT, color TEXT, is_active INTEGER);
            INSERT INTO products VALUES
            ('46', 'Bombacho Bleach 46', 'a', '46', 'bleach', 1),
            ('46b', 'Bleach Bombacho 46', 'a', '46', 'bleach', 1),
            ('44', 'Bombacho Bleach 44', 'a', '44', 'bleach', 1),
            ('45', 'Bombacho Bleach 45', 'a', '45', 'bleach', 0),
            ('42', 'Bombacho Bleach 42', 'a', '42', 'bleach', 1),
            ('31', 'Bleach 31 Bombacho', 'a', '31', 'bleach', 1),
            ('32', 'Bleach Bombacho 12 Oz 32', 'a', '32', 'bleach', 1),
            ('33', 'Bombacho 33', 'b', '33', 'stone', 1),
            ('34', 'Black Bombacho 34', 'a', '34', NULL, 1),
            ('36', 'Bombacho Bleach 36', 'c', '36', 'bleach', 1),
            ('M', 'Bombacho Bleach M', 'a', 'M', 'bleach', 1),
            ('28', 'Black Vaquero 28', 'b', '28', 'black', 1),
            ('40', 'Black 40 Vaquero', 'a', '40', 'black', 1);")?;
        let found = product_siblings(&db, "46", None)?;
        assert_eq!(found.color, "Bleach");
        assert_eq!(found.previous_id.as_deref(), Some("44"));
        assert!(found.next_id.is_none());
        assert_eq!(found.same_color, ["31", "42", "44"]);
        assert_eq!(
            found.other_colors,
            vec![
                ("Black".into(), vec!["34".into()]),
                ("Stone".into(), vec!["33".into()])
            ]
        );
        assert!(product_siblings(&db, "44", None)?.next_id.is_none());
        assert_eq!(
            product_siblings(&db, "45", None)?,
            ProductSiblings::default()
        );
        let draft = SiblingDetails {
            name: "Black Vaquero 30",
            size: "30",
            color: "black",
            category: "Caballero > Moda",
            active: true,
        };
        let edited = product_siblings(&db, "46", Some(draft))?;
        assert_eq!(edited.previous_id.as_deref(), Some("28"));
        assert_eq!(edited.next_id.as_deref(), Some("40"));
        assert_eq!(edited.same_color, ["28", "40"]);
        assert_eq!(found, product_siblings(&db, "46", None)?);
        Ok(())
    }
}
