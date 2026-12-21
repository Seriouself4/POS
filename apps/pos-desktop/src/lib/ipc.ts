import { protectedInvoke as invoke } from './session';
import type {
  ClientDto,
  CompleteExchangeInput,
  ConflictResolutionAction,
  CorteClosedDto,
  CorteSummaryDto,
  CreateSaleInput,
  CsvExportResultDto,
  ExchangePinVerifyDto,
  ExchangePreviewDto,
  ExchangePreviewInput,
  ExchangeResultDto,
  GeneratedBarcodeDto,
  LabelPrinterConfigDto,
  LayawayDto,
  OpenLayawayInput,
  PaymentMethod,
  PendingConflictDto,
  PrintLabelResultDto,
  ProductStockDto,
  ProductStoreStockDto,
  ProductUpsertInput,
  ResetRestockQueueResponseDto,
  RestockPreferencesDto,
  RestockQueueResponseDto,
  SaleDetailDto,
  SaleReceiptDto,
  SalesGroupBy,
  SalesReportResponseDto,
  SaleSummaryDto,
  StoreDto,
  StoreStatusDto,
  SyncResultDto,
} from '../types/pos';

// 1. Config & Store Status
export function getStoreStatus(): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('get_store_status');
}

export function listStores(): Promise<StoreDto[]> {
  return invoke<StoreDto[]>('list_stores');
}

export function importStoreProfile(args: {
  profileJson: string;
  verifyingKeyHex?: string;
}): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('import_store_profile', args);
}

export function importSeedDatabase(args: {
  dbBase64: string;
}): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('import_seed_database', args);
}

export function importStoreCredentials(args: {
  credentialsJson: string;
}): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('import_store_credentials', args);
}

export function updateSyncConfig(args: {
  serverUrl: string;
  syncToken?: string | null;
}): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('update_sync_config', args);
}

export function updateSupervisorPin(args: {
  confirmPin: string;
  newPin: string;
  supervisorName?: string | null;
}): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('update_supervisor_pin', args);
}

export function triggerSync(): Promise<SyncResultDto> {
  return invoke<SyncResultDto>('trigger_sync');
}

export function updatePrinterConfig(args: {
  printerName: string;
  serialPort?: string | null;
  cashDrawerEnabled: boolean;
}): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('update_printer_config', args);
}

export function generateProductBarcode(args: {
  size?: string | null;
}): Promise<GeneratedBarcodeDto> {
  return invoke<GeneratedBarcodeDto>('generate_product_barcode', args);
}

export function printProductLabel(args: {
  productId: string;
  copies: number;
}): Promise<PrintLabelResultDto> {
  return invoke<PrintLabelResultDto>('print_product_label', args);
}

export function updateLabelPrinterConfig(args: {
  config: LabelPrinterConfigDto;
}): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('update_label_printer_config', args);
}

export function printLabelCalibrationTest(): Promise<void> {
  return invoke<void>('print_label_calibration_test');
}

// 2. Catalog & Inventory
export function searchProducts(args: {
  query: string;
  limit?: number;
}): Promise<ProductStockDto[]> {
  return invoke<ProductStockDto[]>('search_products', args);
}

export function upsertProduct(args: {
  input: ProductUpsertInput;
}): Promise<ProductStockDto> {
  return invoke<ProductStockDto>('upsert_product', args);
}

export function listInventory(args: {
  query?: string;
  storeId?: string;
} = {}): Promise<ProductStockDto[]> {
  return invoke<ProductStockDto[]>('list_inventory', args);
}

export function listProductStoreInventories(args: {
  productId: string;
}): Promise<ProductStoreStockDto[]> {
  return invoke<ProductStoreStockDto[]>('list_product_store_inventories', args);
}

export function adjustInventory(args: {
  productId: string;
  deltaQty: number;
  reason: string;
  storeId?: string;
}): Promise<ProductStockDto> {
  return invoke<ProductStockDto>('adjust_inventory', args);
}

export function quickAddZeroStock(args: {
  productId: string;
  qty: number;
}): Promise<ProductStockDto> {
  return invoke<ProductStockDto>('quick_add_zero_stock', args);
}

// 3. Sales
export function createSale(args: {
  input: CreateSaleInput;
}): Promise<SaleReceiptDto> {
  return invoke<SaleReceiptDto>('create_sale', args);
}

export function listSalesHistory(args: {
  limit?: number;
  includeArchive?: boolean;
  dateIso?: string;
} = {}): Promise<SaleSummaryDto[]> {
  return invoke<SaleSummaryDto[]>('list_sales_history', args);
}

export function getSaleDetail(args: {
  ticketId: string;
}): Promise<SaleDetailDto> {
  return invoke<SaleDetailDto>('get_sale_detail', args);
}

export function reprintLastReceipt(): Promise<{
  reprinted: boolean;
  ticketId: string | null;
}> {
  return invoke<{ reprinted: boolean; ticketId: string | null }>(
    'reprint_last_receipt',
  );
}

// 4. Exchanges (F9 Cambio)
export function verifyExchangePin(args: {
  pin: string;
}): Promise<ExchangePinVerifyDto> {
  return invoke<ExchangePinVerifyDto>('verify_exchange_pin', args);
}

export function previewExchange(args: {
  input: ExchangePreviewInput;
}): Promise<ExchangePreviewDto> {
  return invoke<ExchangePreviewDto>('preview_exchange', args);
}

export function completeExchange(args: {
  input: CompleteExchangeInput;
}): Promise<ExchangeResultDto> {
  return invoke<ExchangeResultDto>('complete_exchange', args);
}

// 5. Layaways (Apartados)
export function listClients(args: {
  query?: string;
} = {}): Promise<ClientDto[]> {
  return invoke<ClientDto[]>('list_clients', args);
}

export function createClient(args: {
  name: string;
  phone?: string | null;
  notes?: string | null;
}): Promise<ClientDto> {
  return invoke<ClientDto>('create_client', args);
}

export function listActiveLayaways(args: {
  query?: string;
} = {}): Promise<LayawayDto[]> {
  return invoke<LayawayDto[]>('list_active_layaways', args);
}

export function getOverdue60dLayaways(): Promise<LayawayDto[]> {
  return invoke<LayawayDto[]>('get_overdue_60d_layaways');
}

export function openLayaway(args: {
  input: OpenLayawayInput;
}): Promise<LayawayDto> {
  return invoke<LayawayDto>('open_layaway', args);
}

export function recordLayawayPayment(args: {
  layawayId: string;
  amountCents: number;
  paymentMethod: PaymentMethod;
  cashierName: string;
  reference?: string | null;
}): Promise<LayawayDto> {
  return invoke<LayawayDto>('record_layaway_payment', args);
}

export function cancelLayaway(args: {
  layawayId: string;
}): Promise<LayawayDto> {
  return invoke<LayawayDto>('cancel_layaway', args);
}

// 6. Corte de Caja
export function getCorteSummary(args: {
  dateIso?: string | null;
} = {}): Promise<CorteSummaryDto> {
  return invoke<CorteSummaryDto>('get_corte_summary', args);
}

export function closeCorte(args: {
  countedCashCents: number;
  notes?: string | null;
  cashierName: string;
}): Promise<CorteClosedDto> {
  return invoke<CorteClosedDto>('close_corte', args);
}

// 7. Reports & Restock Queue
export function getSalesReport(args: {
  startUtc: string;
  endUtc: string;
  storeId?: string | null;
  groupBy: SalesGroupBy;
}): Promise<SalesReportResponseDto> {
  return invoke<SalesReportResponseDto>('get_sales_report', args);
}

export function getRestockQueue(args: {
  storeId: string;
  todayStartUtc: string;
}): Promise<RestockQueueResponseDto> {
  return invoke<RestockQueueResponseDto>('get_restock_queue', args);
}

export function resetRestockQueue(args: {
  storeId: string;
  cutoffUtc?: string | null;
}): Promise<ResetRestockQueueResponseDto> {
  return invoke<ResetRestockQueueResponseDto>('reset_restock_queue', args);
}

export function getRestockPreferences(): Promise<RestockPreferencesDto> {
  return invoke<RestockPreferencesDto>('get_restock_preferences');
}

export function setRestockPinnedStore(args: {
  storeId: string | null;
}): Promise<RestockPreferencesDto> {
  return invoke<RestockPreferencesDto>('set_restock_pinned_store', args);
}

export function exportSalesReportCsv(args: {
  query: Parameters<typeof getSalesReport>[0];
  filenameHint: string;
}): Promise<CsvExportResultDto> {
  return invoke<CsvExportResultDto>('export_sales_report_csv', args);
}

// 8. Accounts & Conflicts Reconciliation
export function listPendingConflicts(): Promise<PendingConflictDto[]> {
  return invoke<PendingConflictDto[]>('cashier_list_conflicts');
}

export function resolveConflict(args: {
  eventId: string;
  action: ConflictResolutionAction;
  note?: string;
}): Promise<void> {
  return invoke<void>('cashier_resolve_conflict', args);
}
