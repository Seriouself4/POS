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

export interface StoreStatusDto {
  storeId: string;
  storeName: string;
  role: StoreRole;
  serverUrl: string | null;
  syncPendingCount: number;
  lastSyncAt: string | null;
  lastSyncError: string | null;
  printerName: string | null;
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
  size: string;
  color: string;
  priceCents: number;
  costCents: number;
  active: boolean;
  stockQty: number;
  stockKnown?: boolean;
  apartadosQty: number;
}

export interface ProductUpsertInput {
  id?: string | null;
  sku?: string | null;
  barcode: string;
  name: string;
  labelText?: string | null;
  category: string;
  size: string;
  color: string;
  priceCents: number;
  costCents: number;
  active: boolean;
}

export interface SaleItemInput {
  productId: string;
  qty: number;
  unitPriceCents: number;
}

export interface PaymentInput {
  method: PaymentMethod;
  amountCents: number;
  reference?: string | null;
}

export interface CreateSaleInput {
  items: SaleItemInput[];
  payments: PaymentInput[];
  cashierName: string;
  printReceipt?: boolean;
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
  items: LayawayItemDto[];
}

export interface OpenLayawayInput {
  clientId: string;
  items: SaleItemInput[];
  depositCents: number;
  paymentMethod: PaymentMethod;
  cashierName: string;
  reference?: string | null;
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
}

export type SalesGroupBy =
  | 'category'
  | 'product_color'
  | 'product_color_size'
  | 'sku_detail';

export type SalesPeriodType = 'day' | 'week' | 'month' | 'year';

export interface SalesReportRowDto {
  groupKey: string;
  label: string;
  category: string | null;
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
