// 10 个原生内置观鸟插件聚合入口：支持按 enabledIds 激活、运行时启停切换（不触碰外部覆盖项）。
import { PluginApi } from "pitta-native";
import {
  asBuiltinHostApi,
  batchRegistryUpdates,
  hasBuiltinRegistration,
  setBuiltinDisabledInRegistry,
  syncBuiltinDisabledInRegistry,
  type PittaHostApi,
} from "../hostApi";
import { activateBirdingAtlas, PLUGIN_ID as BIRDING_ATLAS_ID } from "./birdingAtlas";
import { activateBirdingRecords, PLUGIN_ID as BIRDING_RECORDS_ID } from "./birdingRecords";
import { activateBirdPoseTagger, PLUGIN_ID as BIRD_POSE_TAGGER_ID } from "./birdPoseTagger";
import { activateBirdreportSync, PLUGIN_ID as BIRDREPORT_SYNC_ID } from "./birdreportSync";
import {
  activateDenoiseStudio,
  LEGACY_ID as DENOISE_STUDIO_LEGACY_ID,
  PLUGIN_ID as DENOISE_STUDIO_ID,
} from "./denoiseStudioPlugin";
import { activateEbirdSync, PLUGIN_ID as EBIRD_SYNC_ID } from "./ebirdSync";
import { activateFootprintMap, PLUGIN_ID as FOOTPRINT_MAP_ID } from "./footprintMap";
import { activateMultimodalMedia, PLUGIN_ID as MULTIMODAL_MEDIA_ID } from "./multimodalMedia";
import { activateRecognitionWorkbench, PLUGIN_ID as RECOGNITION_WORKBENCH_ID } from "./recognitionWorkbench";
import {
  activateSemanticVlm,
  LEGACY_ID as SEMANTIC_VLM_LEGACY_ID,
  PLUGIN_ID as SEMANTIC_VLM_ID,
} from "./semanticVlmPlugin";
import {
  activateTripChecklist,
  LEGACY_ID as TRIP_CHECKLIST_LEGACY_ID,
  PLUGIN_ID as TRIP_CHECKLIST_ID,
} from "./tripChecklistPlugin";

export { SlotBridgeView } from "./SlotBridgeView";
export type { SlotBridgeViewProps } from "./SlotBridgeView";

export const BUILTIN_BIRDING_PLUGIN_IDS: readonly string[] = [
  RECOGNITION_WORKBENCH_ID,
  BIRDING_ATLAS_ID,
  FOOTPRINT_MAP_ID,
  MULTIMODAL_MEDIA_ID,
  BIRDING_RECORDS_ID,
  TRIP_CHECKLIST_ID,
  EBIRD_SYNC_ID,
  BIRDREPORT_SYNC_ID,
  BIRD_POSE_TAGGER_ID,
  SEMANTIC_VLM_ID,
  DENOISE_STUDIO_ID,
];

const BUILTIN_ACTIVATORS: Record<string, (api: PittaHostApi) => void> = {
  [RECOGNITION_WORKBENCH_ID]: activateRecognitionWorkbench,
  [BIRDING_ATLAS_ID]: activateBirdingAtlas,
  [FOOTPRINT_MAP_ID]: activateFootprintMap,
  [MULTIMODAL_MEDIA_ID]: activateMultimodalMedia,
  [BIRDING_RECORDS_ID]: activateBirdingRecords,
  [TRIP_CHECKLIST_ID]: activateTripChecklist,
  [EBIRD_SYNC_ID]: activateEbirdSync,
  [BIRDREPORT_SYNC_ID]: activateBirdreportSync,
  [BIRD_POSE_TAGGER_ID]: activateBirdPoseTagger,
  [SEMANTIC_VLM_ID]: activateSemanticVlm,
  [DENOISE_STUDIO_ID]: activateDenoiseStudio,
};

function bridgeCatalogMentionsPlugin(pluginId: string, legacyId: string): boolean {
  try {
    const listFn = (PluginApi as unknown as { list?: () => unknown }).list;
    if (typeof listFn !== "function") return false;
    const raw = listFn() as { plugins?: unknown } | null | undefined;
    if (raw == null || typeof raw !== "object" || !Array.isArray(raw.plugins)) return false;
    return raw.plugins.some((entry) => {
      if (entry == null || typeof entry !== "object") return false;
      const e = entry as { id?: unknown; legacyId?: unknown };
      return e.id === pluginId || e.id === legacyId || e.legacyId === pluginId || e.legacyId === legacyId;
    });
  } catch {
    return false;
  }
}

/** 激活全部 10 个内置观鸟插件（若传入 enabledIds，则不在集合内的内置项初始置为禁用）。 */
export function activateBuiltinPlugins(api: PittaHostApi, enabledIds?: ReadonlySet<string>): void {
  const builtinApi = asBuiltinHostApi(api);
  batchRegistryUpdates(() => {
    for (const id of BUILTIN_BIRDING_PLUGIN_IDS) {
      const activate = BUILTIN_ACTIVATORS[id];
      if (typeof activate === "function") {
        activate(builtinApi);
      }
    }
    let effectiveEnabled: Set<string>;
    if (enabledIds == null) {
      effectiveEnabled = new Set<string>(BUILTIN_BIRDING_PLUGIN_IDS);
    } else {
      effectiveEnabled = new Set<string>(enabledIds);
      if (
        !effectiveEnabled.has(SEMANTIC_VLM_ID) &&
        !effectiveEnabled.has(SEMANTIC_VLM_LEGACY_ID) &&
        !bridgeCatalogMentionsPlugin(SEMANTIC_VLM_ID, SEMANTIC_VLM_LEGACY_ID)
      ) {
        effectiveEnabled.add(SEMANTIC_VLM_ID);
      }
      if (
        !effectiveEnabled.has(DENOISE_STUDIO_ID) &&
        !effectiveEnabled.has(DENOISE_STUDIO_LEGACY_ID) &&
        !bridgeCatalogMentionsPlugin(DENOISE_STUDIO_ID, DENOISE_STUDIO_LEGACY_ID)
      ) {
        effectiveEnabled.add(DENOISE_STUDIO_ID);
      }
      if (
        !effectiveEnabled.has(TRIP_CHECKLIST_ID) &&
        !effectiveEnabled.has(TRIP_CHECKLIST_LEGACY_ID) &&
        !bridgeCatalogMentionsPlugin(TRIP_CHECKLIST_ID, TRIP_CHECKLIST_LEGACY_ID)
      ) {
        effectiveEnabled.add(TRIP_CHECKLIST_ID);
      }
    }
    syncBuiltinDisabledInRegistry(effectiveEnabled, BUILTIN_BIRDING_PLUGIN_IDS);
  });
}

/** 切换指定内置插件的启用状态：禁用时立即隐藏其内置 UI 条目，不影响任何外部覆盖项。 */
export function setBuiltinPluginEnabled(pluginId: string, enabled: boolean, api?: PittaHostApi): void {
  if (enabled && api != null && !hasBuiltinRegistration(pluginId)) {
    const activate = BUILTIN_ACTIVATORS[pluginId];
    if (typeof activate === "function") {
      activate(asBuiltinHostApi(api));
    }
  }
  setBuiltinDisabledInRegistry(pluginId, enabled);
}
