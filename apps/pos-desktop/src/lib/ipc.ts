import { invoke as rawInvoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { protectedInvoke as invoke } from './session';
import type {
  CatalogParseVocabDto,
  ClientCompletionResultDto,
  ClientDto,
  CompleteExchangeInput,
  ConflictResolutionAction,
  CorteClosedDto,
  CorteSummaryDto,
  CreateSaleInput,
  CsvExportResultDto,
  DiscountPinVerifyDto,
  ExchangePinVerifyDto,
  ExchangePreviewDto,
  ExchangePreviewInput,
  ExchangeResultDto,
  FieldCompletionResultDto,
  GeneratedBarcodeDto,
  LabelPrinterConfigDto,
  LayawayDetailDto,
  LayawayDto,
  ListLayawaysFilter,
  LocalPrinterInfoDto,
  OpenLayawayInput,
  PaymentMethod,
  PendingConflictDto,
  PrintLabelResultDto,
  ProductCompletionMode,
  ProductCompletionResultDto,
  ProductDeleteInfo,
  ProductPriceAutofillInput,
  ProductSiblingsDto,
  ProductStockDto,
  ProductStoreStockDto,
  ProductUpsertInput,
  RecordLayawayPaymentsInput,
  ResetRestockQueueResponseDto,
  RestockPreferencesDto,
  RestockQueueResponseDto,
  SaleDetailDto,
  SaleReceiptDto,
  InventoryFilterOptionsDto,
  InventorySummaryDto,
  InventorySummaryQuery,
  SalesGroupBy,
  SalesReportResponseDto,
  SaleSummaryDto,
  StoreDto,
  StoreStatusDto,
  SyncResultDto,
} from '../types/pos';

export interface DetectedPackageDto {
  package_dir: string;
  store_code: string;
  store_name: string;
  store_role: string;
  master_api_url: string;
  seed_db_name: string;
  valid: boolean;
  error: string | null;
}

export interface SetupStateDto {
  stage: string;
  staged_store_code: string | null;
  staged_store_name: string | null;
  staged_store_role: string | null;
  staged_master_url: string | null;
  detected_package: DetectedPackageDto | null;
}

export function inspectSetupState(): Promise<SetupStateDto> {
  return invoke<SetupStateDto>('inspect_setup_state');
}

export function installVerifiedPackage(args: {
  packageDir: string;
  expectedStoreCode?: string | null;
}): Promise<SetupStateDto> {
  return invoke<SetupStateDto>('install_verified_package', args);
}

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

export function localPrinters(): Promise<LocalPrinterInfoDto[]> {
  return invoke<LocalPrinterInfoDto[]>('local_printers');
}

export function importHardwareProfile(args: {
  profileJson: string;
}): Promise<StoreStatusDto> {
  return invoke<StoreStatusDto>('import_hardware_profile', args);
}

export function updatePrinterConfig(args: {
  printerName: string;
  serialPort?: string | null;
  cashDrawerEnabled: boolean;
  paperWidth?: string | null;
  columnsOverride?: number | null;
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

export function getProductSiblings(
  productId: string,
  edited?: ProductUpsertInput,
): Promise<ProductSiblingsDto> {
  return invoke('get_product_siblings', { productId, edited });
}

export function applyProductPriceAutofill(
  input: ProductPriceAutofillInput,
): Promise<{ product: ProductStockDto; updatedCount: number }> {
  return invoke('apply_product_price_autofill', { input });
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

export function getProductDeleteInfo(
  productId: string,
): Promise<ProductDeleteInfo> {
  return invoke<ProductDeleteInfo>('get_product_delete_info', { productId });
}

export function softDeleteProduct(productId: string): Promise<void> {
  return invoke<void>('soft_delete_product', { productId });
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

export function verifyDiscountPin(
  pin: string,
): Promise<DiscountPinVerifyDto> {
  return invoke<DiscountPinVerifyDto>('verify_discount_pin', { pin });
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

export function listLayaways(
  filter?: ListLayawaysFilter,
): Promise<LayawayDto[]> {
  return invoke<LayawayDto[]>('list_layaways', filter ? { filter } : {});
}

export function getLayawayDetail(
  layawayId: string,
): Promise<LayawayDetailDto> {
  return invoke<LayawayDetailDto>('get_layaway_detail', { layawayId });
}

export function recordLayawayPayments(
  input: RecordLayawayPaymentsInput,
): Promise<LayawayDto> {
  return invoke<LayawayDto>('record_layaway_payments', { input });
}

export function returnExpiredLayaway(
  layawayId: string,
): Promise<LayawayDto> {
  return invoke<LayawayDto>('return_expired_layaway', { layawayId });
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
  storeId?: string | null;
} = {}): Promise<CorteSummaryDto> {
  return invoke<CorteSummaryDto>('get_corte_summary', args);
}

export function recordNextShiftFloat(args: {
  sourceCorteId: string;
  sourceCorteDate: string;
  openingCashCents: number;
}): Promise<void> {
  return invoke<void>('record_next_shift_float', args);
}

export function closeCorte(args: {
  countedCashCents: number;
  notes?: string | null;
  cashierName: string;
  dateIso?: string | null;
}): Promise<CorteClosedDto> {
  return invoke<CorteClosedDto>('close_corte', args);
}

// 7. Reports & Restock Queue
export function getInventoryFilterOptions(): Promise<InventoryFilterOptionsDto> {
  return invoke<InventoryFilterOptionsDto>('get_inventory_filter_options');
}

export function getInventorySummary(query: InventorySummaryQuery) {
  return invoke<InventorySummaryDto>('get_inventory_summary', { query });
}

type ExportScope = { storeId: string | null; offlineFallback: boolean };

export function exportInventorySummaryCsv(query: InventorySummaryQuery, expectedScope: ExportScope) {
  return invoke<CsvExportResultDto>('export_inventory_summary_csv', {
    query, expectedScope, filenameHint: `inventario-${query.groupBy}`,
  });
}

export function downloadCsv(result: CsvExportResultDto) {
  if (result.savedPath || typeof URL.createObjectURL !== 'function') return;
  const blob = new Blob([result.csvContent], { type: 'text/csv;charset=utf-8;' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = result.filename;
  document.body.appendChild(link);
  link.click();
  link.remove();
  URL.revokeObjectURL(url);
}

export function getSalesReport(args: {
  startUtc: string;
  endUtc: string;
  storeId?: string | null;
  groupBy: SalesGroupBy;
  tzName?: string;
  tzOffsetMinutes?: number;
  includeApprox?: boolean;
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
  expectedScope: ExportScope;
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

// 9. Completion & Catalog Parsing
export function completeProducts(
  query: string,
  mode: ProductCompletionMode,
  limit?: number,
): Promise<ProductCompletionResultDto> {
  const args = limit !== undefined ? { query, mode, limit } : { query, mode };
  return invoke<ProductCompletionResultDto>('complete_products', args);
}

export function completeCatalogField(
  field: 'color' | 'size' | 'category',
  query: string,
  limit?: number,
): Promise<FieldCompletionResultDto> {
  const args = limit !== undefined ? { field, query, limit } : { field, query };
  return invoke<FieldCompletionResultDto>('complete_catalog_field', args);
}

export function getCatalogParseVocab(): Promise<CatalogParseVocabDto> {
  return invoke<CatalogParseVocabDto>('get_catalog_parse_vocab');
}

export function completeClients(
  query: string,
  limit?: number,
): Promise<ClientCompletionResultDto> {
  const args = limit !== undefined ? { query, limit } : { query };
  return invoke<ClientCompletionResultDto>('complete_clients', args);
}

export async function onCatalogUpdated(cb: () => void): Promise<() => void> {
  if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) {
    return () => {};
  }
  try {
    return await listen('catalog:updated', () => {
      cb();
    });
  } catch {
    return () => {};
  }
}

// 10. Updates & Repair (callable while signed out; raw invoke without cashierNonce)
export type UpdaterState =
  | 'idle'
  | 'checking'
  | 'downloading'
  | 'ready'
  | 'applying'
  | 'error'
  | 'disabled_unsigned'
  | 'up_to_date';

export interface UpdaterStatusDto {
  state: UpdaterState;
  current_version: string;
  available_version: string | null;
  notes: string | null;
  last_checked_at: string | null;
  error_code: string | null;
  error_message: string | null;
  can_apply: boolean;
  repair_available: boolean;
  post_upgrade_verified: boolean;
  pending_target_version: string | null;
}

function invokeUpdater(command: string): Promise<UpdaterStatusDto> {
  return rawInvoke<UpdaterStatusDto>(command).catch((err) => {
    throw err instanceof Error ? err : new Error(String(err));
  });
}

export function getUpdaterStatus(): Promise<UpdaterStatusDto> {
  return invokeUpdater('get_updater_status');
}

export function checkForUpdates(): Promise<UpdaterStatusDto> {
  return invokeUpdater('check_for_updates');
}

export function applyPendingUpdate(): Promise<UpdaterStatusDto> {
  return invokeUpdater('apply_pending_update');
}

export function runRepairInstall(): Promise<UpdaterStatusDto> {
  return invokeUpdater('run_repair_install');
}
