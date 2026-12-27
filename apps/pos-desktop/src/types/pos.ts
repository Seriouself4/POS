import type { OriginType } from '../lib/categories';

export type { OriginType };

export type StoreRole = 'master' | 'satellite';

export type PaymentMethod = 'cash' | 'card' | 'transfer' | 'voucher';

export type PosTab =
  | 'ventas'
  | 'clientes'
  | 'productos'
  | 'inventario'
  | 'corte'
  | 'config';

export interface StoreDto {
  id: string;
  code: string;
  name: string;
  role: string;
  isActive: boolean;
}

export interface ProductStoreStockDto {
  storeId: string;
  storeCode: string;
  storeName: string;
  role: string;
  stockQty: number;
  stockKnown?: boolean;
  apartadosQty: number;
  reservedUnDeductedQty?: number;
  availableQty?: number;
}

export interface LabelPrinterConfigDto {
  labelPrinterName: string;
  widthDots: number;
  heightDots: number;
  gapDots: number;
  xOffsetDots: number;
  yOffsetDots: number;
  rotation: number;
  darkness: number;
}

export interface GeneratedBarcodeDto {
  barcode: string;
  symbology: string;
}

export interface PrintLabelResultDto {
  copies: number;
  symbology: string;
  printerName: string;
  effectiveLabelText: string;
  formattedPrice: string;
}

export interface LocalPrinterInfoDto {
  name: string;
  portName: string;
  driverName: string;
  isDefault: boolean;
  suggestedRole: string;
  suggestedPaperWidth: string | null;
}

export interface StoreStatusDto {
  storeId: string;
  storeName: string;
  role: StoreRole;
  serverUrl: string | null;
  syncPendingCount: number;
  lastSyncAt: string | null;
  lastSyncError: string | null;
  printerName: string | null;
  serialPort?: string | null;
  paperWidth?: string;
  columnsOverride?: number | null;
  cashDrawerEnabled: boolean;
  hasSyncToken: boolean;
  labelPrinter: LabelPrinterConfigDto;
}

export interface SyncResultDto {
  pushed: number;
  pulled: number;
  lastSyncAt: string | null;
  error: string | null;
}

export interface ProductStockDto {
  id: string;
  sku: string;
  barcode: string;
  name: string;
  labelText?: string | null;
  category: string;
  originType?: OriginType | null;
  size: string;
  color: string;
  priceCents: number;
  costCents: number;
  active: boolean;
  stockQty: number;
  stockKnown?: boolean;
  apartadosQty: number;
  reservedUnDeductedQty?: number;
  availableQty?: number;
}

export interface ProductUpsertInput {
  id?: string | null;
  sku?: string | null;
  barcode: string;
  name: string;
  labelText?: string | null;
  category: string;
  originType?: OriginType | null;
  size: string;
  color: string;
  priceCents: number;
  costCents: number;
  active: boolean;
}

export interface ProductSiblingsDto {
  color: string;
  inferredSizes?: Record<string, string>;
  previousId: string | null;
  nextId: string | null;
  sameColor: ProductStockDto[];
  otherColors: { color: string; products: ProductStockDto[] }[];
}

export interface ProductPriceChange {
  productId: string;
  expectedName: string;
  expectedSize: string;
  expectedColor: string;
  expectedPriceCents: number;
  priceCents: number;
}

export interface ProductPriceAutofillInput {
  primary: ProductUpsertInput;
  expectedPriceCents: number;
  siblings: ProductPriceChange[];
}

export interface SaleItemInput {
  productId: string;
  qty: number;
  unitPriceCents: number;
  discountCents?: number;
}

export interface PaymentInput {
  method: PaymentMethod;
  amountCents: number;
  reference?: string | null;
  tenderedCents?: number;
}

export interface CreateSaleInput {
  items: SaleItemInput[];
  payments: PaymentInput[];
  cashierName: string;
  printReceipt?: boolean;
  discountAuthPin?: string | null;
}

export interface DiscountPinVerifyDto {
  valid: boolean;
  authorizerName?: string | null;
}

export interface ProductDeleteInfo {
  lastTransactionAt: string | null;
  openLayawayCount: number;
}

export interface SaleReceiptDto {
  ticketId: string;
  folio: string;
  createdAt: string;
  totalCents: number;
  payments: PaymentInput[];
  items: SaleItemInput[];
  printed: boolean;
}

export interface SaleSummaryDto {
  ticketId: string;
  folio: string;
  createdAt: string;
  totalCents: number;
  itemCount: number;
  isReadonlyArchive: boolean;
}

export interface SaleDetailItemDto {
  productId: string;
  barcode: string;
  name: string;
  qty: number;
  unitPriceCents: number;
  lineTotalCents: number;
}

export interface SaleDetailDto {
  ticketId: string;
  folio: string;
  createdAt: string;
  cashierName: string;
  totalCents: number;
  isReadonlyArchive: boolean;
  items: SaleDetailItemDto[];
  payments: PaymentInput[];
}

export interface ExchangePinVerifyDto {
  valid: boolean;
  supervisorName: string | null;
}

export interface ExchangeItemInput {
  productId: string;
  qty: number;
}

export interface ExchangePreviewInput {
  originalTicketId?: string | null;
  returnedItems: ExchangeItemInput[];
  replacementItems: ExchangeItemInput[];
}

export interface ExchangePreviewDto {
  requiresPin: boolean;
  returnCreditCents: number;
  replacementTotalCents: number;
  netDueCents: number;
}

export interface CompleteExchangeInput {
  originalTicketId?: string | null;
  supervisorPin?: string | null;
  returnedItems: ExchangeItemInput[];
  replacementItems: ExchangeItemInput[];
  extraPayments: PaymentInput[];
  cashierName: string;
}

export interface ExchangeResultDto {
  exchangeId: string;
  folio?: string;
  createdAt?: string;
  returnCreditCents: number;
  replacementTotalCents: number;
  netDueCents: number;
}

export interface ClientDto {
  id: string;
  name: string;
  phone: string | null;
  notes: string | null;
}

export interface LayawayItemDto {
  productId: string;
  productName: string;
  barcode: string;
  qty: number;
  unitPriceCents: number;
  sizeSnapshot?: string | null;
  colorSnapshot?: string | null;
}

export interface LayawayDto {
  id: string;
  folio: string;
  clientId: string;
  clientName: string;
  clientPhone: string | null;
  createdAt: string;
  daysOpen: number;
  isOverdue60d: boolean;
  totalCents: number;
  paidCents: number;
  balanceCents: number;
  status: string;
  closedReason?: string | null;
  closedAt?: string | null;
  closedByName?: string | null;
  closedStockEffect?: string | null;
  items: LayawayItemDto[];
}

export interface OpenLayawayInput {
  clientId: string;
  items: SaleItemInput[];
  depositCents: number;
  paymentMethod: PaymentMethod;
  cashierName: string;
  reference?: string | null;
  payments?: PaymentInput[];
}

export interface LayawayPaymentRecordDto {
  id: string;
  layawayId: string;
  batchId?: string | null;
  method: string;
  amountCents: number;
  tenderedCents: number;
  changeCents: number;
  reference?: string | null;
  cashierId?: string | null;
  cashierName?: string | null;
  paidAt: string;
}

export interface LayawayDetailDto {
  layaway: LayawayDto;
  stockAlreadyDeducted: boolean;
  clientRecordDeleted: boolean;
  missingItemsHistory: boolean;
  missingVariantSnapshots: boolean;
  payments: LayawayPaymentRecordDto[];
}

export interface ListLayawaysFilter {
  statusFilter?: string;
  query?: string;
  dateFrom?: string;
  dateTo?: string;
}

export interface RecordLayawayPaymentsInput {
  layawayId: string;
  mode: 'abono' | 'liquidation';
  payments: PaymentInput[];
  expectedBalanceCents?: number;
}

export interface CorteSummaryDto {
  date: string;
  salesCount: number;
  salesTotalCents: number;
  cashCents: number;
  cardCents: number;
  transferCents: number;
  voucherCents: number;
  layawayDepositsCents: number;
  exchangesNetCents: number;
  expectedDrawerCents: number;
  combinedReceiptsCents?: number;
  layawayCashCents?: number;
  layawayCardCents?: number;
  layawayTransferCents?: number;
  layawayVoucherCents?: number;
  totalCashCents?: number;
  totalCardCents?: number;
  totalTransferCents?: number;
  totalVoucherCents?: number;
  openingCashCents?: number;
  storeId?: string | null;
  storeName?: string | null;
  latestCorteClosedAt?: string | null;
}

export interface CorteClosedDto {
  id: string;
  closedAt: string;
  countedCashCents: number;
  expectedDrawerCents: number;
  differenceCents: number;
}

export interface CartLine {
  product: ProductStockDto;
  qty: number;
  unitPriceCents: number;
  discountCents: number;
}

export interface VentaTicket {
  id: string;
  number: number;
  items: CartLine[];
  selectedIdx: number;
  discountAuthPin?: string;
}

export interface LastSaleSummary {
  totalCents: number;
  paidCents: number;
  changeCents: number;
}

export type SalesGroupBy =
  | 'by_sale'
  | 'category'
  | 'product_color'
  | 'product_color_size'
  | 'sku_detail'
  | 'programacion';

export type SalesPeriodType = 'day' | 'week' | 'month' | 'year';

export interface StoreFreshnessDto {
  storeId: string;
  storeCode: string;
  storeName: string;
  lastSyncAt: string | null;
  isStale: boolean;
}

export interface BranchPeriodMetricDto {
  storeId: string;
  storeCode: string;
  storeName: string;
  revenueCents: number;
  qty: number;
}

export interface FixedWeekBucketDto {
  bucketIndex: number;
  label: string;
  startDay: number;
  endDay: number;
  currentRevenueCents: number;
  currentQty: number;
  priorYearRevenueCents: number;
  priorYearQty: number;
  yoyDeltaCents: number;
  yoyPct: number | null;
  byBranch: BranchPeriodMetricDto[];
}

export interface OriginBreakdownDto {
  propioTallerRevenueCents: number;
  manufacturedRevenueCents: number;
  manufacturedQty: number;
  serviceBastillasRevenueCents: number;
  serviceBastillasQty: number;
  resaleRevenueCents: number;
  resaleQty: number;
}

export interface BranchYtdProgressDto {
  storeId: string;
  storeCode: string;
  storeName: string;
  ytdRevenueCents: number;
  ytdQty: number;
  priorYearFullRevenueCents: number;
  priorYearYtdRevenueCents: number;
  annualProgressPct: number | null;
  branchSharePct: number;
  openLayawaysCents: number;
}

export interface ExecutiveSummaryDto {
  priorYearPeriodRevenueCents: number;
  priorYearPeriodQty: number;
  yoyRevenueDeltaCents: number;
  yoyRevenuePct: number | null;
  yoyQtyDelta: number;
  yoyQtyPct: number | null;
  ytdRevenueCents: number;
  ytdQty: number;
  priorYearFullRevenueCents: number;
  ytdAnnualProgressPct: number | null;
  remainingToMatchPriorCents: number;
  remainingDaysInPeriod: number;
  dailyPaceNeededCents: number;
  paceBaselineLabel: string;
  avgTicketCents: number;
  piecesPerTicket: number;
  openLayawaysTotalCents: number;
  branches: BranchYtdProgressDto[];
  originBreakdown: OriginBreakdownDto;
  weeklyBuckets: FixedWeekBucketDto[];
}

export interface BranchStockMiniDto {
  storeId: string;
  storeCode: string;
  storeName: string;
  availableQty: number;
}

export interface BranchShareDto {
  storeId: string;
  storeCode: string;
  storeName: string;
  qty: number;
  revenueCents: number;
  sharePct: number;
}

export interface SizeCurvePointDto {
  size: string;
  soldQty: number;
  availableStockTotal: number;
  byBranchStock: BranchStockMiniDto[];
}

export interface ProgramacionRowDto {
  groupKey: string;
  lineLabel: string;
  washLabel: string;
  soldQty: number;
  soldRevenueCents: number;
  branchShares: BranchShareDto[];
  availableStock3Stores: number;
  byBranchStock: BranchStockMiniDto[];
  weeklyRunRate: number;
  weeksOfCover: number | null;
  sizeCurve: SizeCurvePointDto[];
}

export interface BranchInventoryCellDto {
  stockMissing?: boolean;
  stockPartial?: boolean;
  storeId: string;
  storeCode: string;
  storeName: string;
  stockQty: number;
  apartadosQty: number;
  availableQty: number;
}

export interface SalesReportRowDto {
  groupKey: string;
  label: string;
  category: string | null;
  originType?: OriginType;
  productName: string | null;
  color: string | null;
  size: string | null;
  barcode: string | null;
  sku: string | null;
  netQty: number;
  netRevenueCents: number;
}

export interface SalesReportResponseDto {
  startUtc: string;
  endUtc: string;
  storeId: string | null;
  storeName: string;
  groupBy: SalesGroupBy;
  totalNetQty: number;
  totalNetRevenueCents: number;
  offlineFallback: boolean;
  offlineNotice: string | null;
  rows: SalesReportRowDto[];
  individualSales: IndividualSaleRowDto[];
  totalSaleTransactions: number;
  approxTimestampCount: number;
  missingTimestampCount: number;
  resolvedTimezone: string;
  heatmap: { cells: Array<{
    weekday: number;
    hour: number;
    state: 'out_of_range' | 'zero' | 'active';
    salesCount: number;
    revenueCents: number;
    unitsSold: number;
    approxCount: number;
  }> };
  executiveSummary?: ExecutiveSummaryDto | null;
  programacionRows?: ProgramacionRowDto[];
  storeFreshness?: StoreFreshnessDto[];
  whatsappSummaryText?: string | null;
  branchColumns?: BranchPeriodMetricDto[];
}

export interface IndividualSaleRowDto {
  txId: string;
  folio: string | null;
  sourceType: 'sale' | 'archive_sale' | 'layaway_payoff' | 'exchange_adjustment';
  storeId: string;
  storeName: string;
  occurredAtUtc: string | null;
  occurredAtLocal: string | null;
  localDate: string | null;
  localTime: string | null;
  localWeekday: number | null;
  localHour: number | null;
  timestampPrecision: 'exact' | 'archive_approx' | 'missing';
  lineCount: number;
  netQty: number;
  netRevenueCents: number;
}

export type InventoryGroupBy = 'color_tela' | 'color' | 'estilo' | 'color_size' | 'estilo_color_size' | 'sku_detail';

export interface InventorySummaryQuery {
  storeId?: string;
  groupBy: InventoryGroupBy;
  colorTela?: string;
  color?: string;
  estilo?: string;
  size?: string;
  category?: string;
  stockFilter?: 'all' | 'in_stock' | 'zero_stock' | 'low_stock' | 'with_layaways' | 'no_sales_60d';
  originFilter?: OriginType;
  allStores?: boolean;
  search?: string;
}

export interface InventorySummaryTotals {
  stockMissing?: boolean;
  stockPartial?: boolean;
  skuCount: number;
  stockQty: number;
  apartadosQty: number;
  reservedUnDeductedQty: number;
  availableQty: number;
}

export interface InventorySummaryItem extends Omit<InventorySummaryTotals, 'skuCount'> {
  productId: string;
  sku: string | null;
  barcode: string;
  name: string;
  estilo: string;
  category: string;
  originType?: OriginType;
  color: string;
  colorTela: string;
  size: string;
  minStock: number;
  storeId: string;
  storeCode?: string;
  storeName: string;
  lastSoldAt?: string | null;
  daysSinceLastSale?: number | null;
  branchStocks?: BranchInventoryCellDto[];
  hasTransferGap?: boolean;
}

export interface InventoryGroup {
  label: string;
  totals: InventorySummaryTotals;
  items: InventorySummaryItem[];
  branchStocks?: BranchInventoryCellDto[];
  hasTransferGap?: boolean;
  originType?: OriginType | null;
}

export interface InventoryFilterOptionsDto {
  estilos: string[];
  sizes: string[];
  categories: string[];
}

export interface InventorySummaryDto {
  storeId: string;
  storeName: string;
  offlineFallback: boolean;
  groupBy: InventoryGroupBy;
  totals: InventorySummaryTotals;
  rows: InventoryGroup[];
}

export interface RestockQueueItemDto {
  productId: string;
  barcode: string;
  sku: string;
  name: string;
  category: string;
  color: string;
  size: string;
  netSoldQty: number;
  masterRestockedQty: number;
  pendingQty: number;
  currentStockQty: number;
  stockKnown?: boolean;
}

export interface RestockQueueResponseDto {
  storeId: string;
  storeName: string;
  cutoffUtc: string;
  refreshedAtUtc: string;
  totalPendingQty: number;
  offlineFallback: boolean;
  offlineNotice: string | null;
  items: RestockQueueItemDto[];
}

export interface ResetRestockQueueResponseDto {
  storeId: string;
  cutoffUtc: string;
  offlineFallback: boolean;
  offlineNotice: string | null;
}

export interface RestockPreferencesDto {
  pinnedStoreId: string | null;
}

export interface CsvExportResultDto {
  filename: string;
  savedPath: string;
  csvContent: string;
}

export type ConflictResolutionAction = 'approve_apply' | 'dismiss';

export interface PendingConflictDto {
  eventId: string;
  reason: string;
  storeId?: string | null;
  actorId?: string | null;
  eventType?: string | null;
  occurredAt?: string | null;
}

export type ProductCompletionMode =
  | 'sale_search'
  | 'barcode_or_name'
  | 'description';

export interface ProductCompletionResultDto {
  items: ProductStockDto[];
  totalMatches: number;
  truncated: boolean;
  exactBarcodeMatch: ProductStockDto | null;
  commonPrefix: string | null;
  uniqueProduct: boolean;
}

export interface FieldCompletionResultDto {
  items: string[];
  totalMatches: number;
  truncated: boolean;
  commonPrefix: string | null;
}

export interface CatalogParseVocabDto {
  colors: string[];
  sizes: string[];
  models: string[];
}

export interface ClientCompletionResultDto {
  items: ClientDto[];
  totalMatches: number;
  truncated: boolean;
  commonPrefix: string | null;
}
