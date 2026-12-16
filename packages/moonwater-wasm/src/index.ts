/**
 * `@moonwater/wasm` — Zero-dependency embeddable WASM SDK for Project Moonwater.
 *
 * License: MIT OR Apache-2.0
 */

export {
  canonicalJson,
  hexOfBytes,
  isDigest,
} from './canonical.js';

export {
  IncrementalSha256,
  sha256Hex,
} from './sha256.js';

export {
  DEFAULT_DEVICE_MEMORY_GIB,
  DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
  EXECUTION_ONLY_PROFILE_NOTE,
  MAX_STREAM_CHUNK_BYTES,
  MIN_STREAM_CHUNK_BYTES,
  STREAM_INLINE_OUTPUT_LIMIT_BYTES,
  clampStreamChunkBytes,
  formatByteCount,
  formatChunkSizeLabel,
  formatStreamingBadge,
  resolveBrowserExecutionProfile,
  type BrowserExecutionProfile,
  type BrowserExecutionProfileOptions,
  type DeviceMemorySource,
  type ExecutionMemoryTier,
  type ExecutionTier,
} from './environment.js';

export {
  MOONWATER_VERSION,
  RECEIPT_SCHEMA_VERSION,
  buildRecipeReceipt,
  buildToolReceipt,
  compareReceiptVerification,
  parseReceiptJson,
  type BuildRecipeReceiptParams,
  type BuildToolReceiptParams,
  type ParseReceiptResult,
  type ReceiptDecompressCodec,
  type ReceiptDigest,
  type ReceiptVerificationContext,
  type ReceiptVerificationResult,
  type RecipeReceipt,
  type StreamDigest,
  type ToolReceipt,
} from './receipt.js';

export {
  DEFAULT_PREVIEW_LIMIT_BYTES,
  MoonwaterWasmError,
  createMoonwaterStreamSession,
  encodeMultiInputs,
  inspectMoonwaterModule,
  runMoonwaterTool,
  tryCreateMoonwaterStreamSession,
  type CreateStreamSessionOptions,
  type InspectModuleOptions,
  type MoonwaterModuleInput,
  type MoonwaterModuleInspection,
  type MoonwaterStreamSession,
  type MoonwaterWasmErrorOptions,
  type RunMoonwaterToolOptions,
  type RunMoonwaterToolResult,
  type StreamExecutionMeta,
  type StreamInputSource,
  type StreamProgressEvent,
} from './abi.js';

export {
  runMoonwaterRecipe,
  type DataFlowComputeWeight,
  type DataFlowPortRole,
  type DataFlowVolumeProfile,
  type MoonwaterRecipe,
  type RecipeEdgeFlowKind,
  type RecipeEdgeSpec,
  type RecipeInputBinding,
  type RecipeProgressEvent,
  type RecipeStepResult,
  type RecipeStepSpec,
  type RecipeToolRef,
  type RecipeTopology,
  type RecipeWavePlan,
  type RunMoonwaterRecipeOptions,
  type RunMoonwaterRecipeResult,
  type ToolDataFlowHint,
} from './recipe.js';

export {
  buildFaiFromText,
  computeFaiByteRange,
  makeVirtualOffset,
  parseBaiIndex,
  parseCsiIndex,
  parseFaiIndex,
  parseGenomicIndex,
  parseGenomicRegion,
  parseTbiIndex,
  queryBaiChunks,
  queryCsiChunks,
  queryTbiChunks,
  sliceFastaBlob,
  sliceIndexedBamBlob,
  sliceIndexedTabixBlob,
  virtualCoffset,
  virtualUoffset,
  type BaiIndex,
  type BaiRefIndex,
  type CsiBin,
  type CsiIndex,
  type CsiRefIndex,
  type FaiByteRange,
  type FaiEntry,
  type FaiIndex,
  type ParsedGenomicIndex,
  type ParsedGenomicRegion,
  type SlicedBamRegion,
  type SlicedFastaRegion,
  type SlicedTabixRegion,
  type TabixHeader,
  type TbiIndex,
  type VirtualChunk,
} from './indexing.js';
