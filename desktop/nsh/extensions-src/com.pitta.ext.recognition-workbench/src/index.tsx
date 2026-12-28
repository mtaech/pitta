import { cleanup, effect, Scroll, signal, Text, token, View, type Component } from "nsh";
import { Button, Input } from "nsh/base";
import { PluginApi, StateApi } from "pitta-native";

export const PLUGIN_ID = "com.pitta.ext.recognition-workbench";
export const LEGACY_ID = "pitta.recognition.workbench";

export type PittaPanelKind =
  | "tool_window"
  | "inspector_section"
  | "center_view"
  | "status_widget"
  | "popover"
  | "settings_page";

export interface PittaPanelDescriptor {
  pluginId: string;
  legacyId?: string;
  slotId: string;
  title: string;
  kind: PittaPanelKind;
  placement?: string;
  order?: number;
  visibleWhen?: string;
  render: Component;
}

export interface PittaActionDescriptor {
  pluginId: string;
  id: string;
  label: string;
  group?: string;
  shortcut?: string;
  priority?: number;
  visibleWhen?: string;
  enableWhen?: string;
  run: () => void;
}

export interface PittaDialogDescriptor {
  pluginId: string;
  slotId: string;
  title: string;
  render: Component;
}

export interface PittaHostApi {
  version: "pitta-host-1.0";
  apiVersion: "1.0";
  snapshot(): unknown;
  shell(): unknown;
  dispatch(commandJson: string): unknown;
  notify(message: string, isError?: boolean): void;
  openCenterView(viewId: string): void;
  openToolWindow(slotId: string, placement?: string): void;
  openDialog(dialogId: string, pluginId?: string): void;
  closeDialog(): void;
  register(panel: Component): void;
  registerPanel(panel: PittaPanelDescriptor): void;
  registerAction(action: PittaActionDescriptor): void;
  registerDialog(dialog: PittaDialogDescriptor): void;
}

interface SubjectRow {
  index: number;
  displayName: string;
  latinName: string;
  confidence: number;
  verified: boolean;
  source: string;
  needsReview: boolean;
}

interface RecognitionSnapshot {
  activePhoto: {
    name: string;
    path: string;
    taxonName: string;
    humanVerified: boolean;
    recognitionStatus: string;
  } | null;
  subjectCount: number;
  subjects: SubjectRow[];
  providers: string[];
  modelsLoaded: boolean;
  needsReviewCount: number;
}

interface CatalogItem {
  cnName: string;
  latinName: string;
  family: string;
  protection: "I" | "II" | null;
}

interface MutateResult {
  ok: boolean;
  action: string;
  message: string;
}

interface QuickIdentifyResult {
  ok: boolean;
  status: string;
  candidates: unknown[];
  message: string;
}

function formatConfidence(value: number | null | undefined): string {
  if (typeof value !== "number" || !Number.isFinite(value)) return "";
  if (value > 0 && value < 0.1) return value.toFixed(2) + "%";
  return value.toFixed(1) + "%";
}

function readRecognitionState(): RecognitionSnapshot {
  try {
    const raw = PluginApi.recognitionState() as Partial<RecognitionSnapshot> | null;
    if (raw && typeof raw === "object") {
      return {
        activePhoto: raw.activePhoto ?? null,
        subjectCount: typeof raw.subjectCount === "number" ? raw.subjectCount : 0,
        subjects: Array.isArray(raw.subjects) ? raw.subjects : [],
        providers: Array.isArray(raw.providers) ? raw.providers : [],
        modelsLoaded: Boolean(raw.modelsLoaded),
        needsReviewCount: typeof raw.needsReviewCount === "number" ? raw.needsReviewCount : 0,
      };
    }
  } catch {
    // Fall back to empty snapshot when bridge is unavailable.
  }
  return {
    activePhoto: null,
    subjectCount: 0,
    subjects: [],
    providers: [],
    modelsLoaded: false,
    needsReviewCount: 0,
  };
}

function searchSpeciesCatalog(query: string, limit = 12): CatalogItem[] {
  try {
    const res = PluginApi.catalogSearch(query, limit) as { items?: CatalogItem[] } | null;
    return Array.isArray(res?.items) ? res.items : [];
  } catch {
    return [];
  }
}

function readHostPhotoCount(): number {
  try {
    const snap = StateApi.snapshot() as { total?: number; itemCount?: number } | null;
    if (typeof snap?.total === "number") return snap.total;
    if (typeof snap?.itemCount === "number") return snap.itemCount;
  } catch {
    // Ignore when state bridge is unavailable in unit tests.
  }
  return 0;
}

function cardStyle() {
  return {
    padding: 10,
    gap: 6,
    borderRadius: 4,
    borderWidth: 0.5,
    borderStyle: "solid" as const,
    borderColor: token("border"),
    backgroundColor: token("card"),
  };
}

function buttonStyle(primary = false) {
  return {
    paddingHorizontal: 10,
    paddingVertical: 5,
    borderRadius: 4,
    borderWidth: 0.5,
    borderStyle: "solid" as const,
    borderColor: token(primary ? "primary" : "border"),
    backgroundColor: token(primary ? "primary" : "pitta-button"),
  };
}

export default function activate(api: PittaHostApi) {
  const SubjectReviewPanel: Component = () => {
    const rec = signal<RecognitionSnapshot>(readRecognitionState());
    const statusText = signal("");

    const refresh = () => {
      rec.set(readRecognitionState());
    };

    const confirmSubject = (subjectIndex: number) => {
      const res = PluginApi.mutateSubject(
        JSON.stringify({ action: "confirm", subjectIndex }),
      ) as MutateResult;
      statusText.set(res?.message || "已确认主体");
      api.notify(res?.message || "已确认主体", !res?.ok);
      refresh();
    };

    const deleteSubject = (subjectIndex: number) => {
      const res = PluginApi.mutateSubject(
        JSON.stringify({ action: "delete", subjectIndex }),
      ) as MutateResult;
      statusText.set(res?.message || "已删除主体");
      api.notify(res?.message || "已删除主体", !res?.ok);
      refresh();
    };

    return (
      <View testID="rw-subject-review" style={{ flex: 1, gap: 8, padding: 10, backgroundColor: token("background") }}>
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
          <Text style={{ fontSize: 13, fontWeight: "600", color: token("foreground") }}>
            主体校核 ({rec().needsReviewCount} 待复核)
          </Text>
          <Button style={buttonStyle()} onPress={refresh}>
            <Text style={{ fontSize: 12, color: token("foreground") }}>刷新</Text>
          </Button>
        </View>
        <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
          {rec().activePhoto ? rec().activePhoto!.name : "未选中照片"}
        </Text>
        <Scroll style={{ flex: 1 }} contentStyle={{ gap: 6 }}>
          <Each of={rec().subjects} key={(s) => s.index}>
            {(s) => (
              <View style={cardStyle()}>
                <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                  <Text style={{ fontSize: 13, fontWeight: "600", color: token("foreground") }}>
                    {s().displayName}
                  </Text>
                  <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
                    {formatConfidence(s().confidence)}
                  </Text>
                </View>
                <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{s().latinName}</Text>
                <View style={{ flexDirection: "row", gap: 6 }}>
                  <Button style={buttonStyle(true)} onPress={() => confirmSubject(s().index)}>
                    <Text style={{ fontSize: 12, color: token("primary-foreground") }}>确认</Text>
                  </Button>
                  <Button style={buttonStyle()} onPress={() => api.openDialog("species_correct", PLUGIN_ID)}>
                    <Text style={{ fontSize: 12, color: token("foreground") }}>改判</Text>
                  </Button>
                  <Button style={buttonStyle()} onPress={() => deleteSubject(s().index)}>
                    <Text style={{ fontSize: 12, color: token("pitta-danger") }}>删除</Text>
                  </Button>
                </View>
              </View>
            )}
          </Each>
        </Scroll>
        <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{statusText()}</Text>
      </View>
    );
  };

  const RecognitionCardPanel: Component = () => {
    const rec = signal<RecognitionSnapshot>(readRecognitionState());
    effect(() => {
      let stopped = false;
      let sub: { next: () => Promise<unknown>; stop: () => void } | null = null;
      try {
        const api = StateApi as unknown as {
          subscribe?: () => { next: () => Promise<unknown>; stop: () => void };
        };
        if (typeof api.subscribe === "function") {
          sub = api.subscribe();
          (async () => {
            while (!stopped && sub != null) {
              try {
                const ev = await sub.next();
                if (!ev || stopped) return;
                rec.set(readRecognitionState());
              } catch {
                return;
              }
            }
          })();
        }
      } catch {
        // Ignore when state bridge subscription is unavailable in unit tests.
      }
      cleanup(() => {
        stopped = true;
        try {
          sub?.stop();
        } catch {
          // Ignore teardown error.
        }
      });
    });
    const statusLabel = () => {
      if (rec().subjectCount > 0) return "主体 " + String(rec().subjectCount);
      return rec().modelsLoaded ? "模型就绪" : "无本地模型";
    };
    const secondaryBtnStyle = () => ({
      flex: 1,
      minWidth: 0,
      height: 24,
      alignItems: "center" as const,
      justifyContent: "center" as const,
      paddingHorizontal: 8,
      borderRadius: 4,
      borderWidth: 0.5,
      borderStyle: "solid" as const,
      borderColor: token("border"),
      backgroundColor: token("pitta-button-secondary"),
    });
    return (
      <View testID="rw-recognition-card" style={{ flexDirection: "column", gap: 6 }}>
        <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
          <Text
            style={{
              flex: 1,
              minWidth: 0,
              fontSize: rec().activePhoto?.taxonName ? 13 : 12,
              fontWeight: rec().activePhoto?.taxonName ? "600" : "400",
              color: rec().activePhoto?.taxonName ? token("foreground") : token("muted-foreground"),
              numberOfLines: 1,
              textOverflow: "ellipsis",
            }}
          >
            {rec().activePhoto?.taxonName || "暂无识别结果"}
          </Text>
          <Text style={{ flexShrink: 0, fontSize: 12, color: token("muted-foreground") }}>
            {statusLabel()}
          </Text>
        </View>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <Button style={secondaryBtnStyle()} onPress={() => api.openToolWindow("subject_review", "right")}>
            <Text style={{ fontSize: 12, color: token("foreground") }}>主体校核</Text>
          </Button>
          <Button style={secondaryBtnStyle()} onPress={() => api.openDialog("species_correct", PLUGIN_ID)}>
            <Text style={{ fontSize: 12, color: token("foreground") }}>修正物种</Text>
          </Button>
        </View>
      </View>
    );
  };

  const RecognitionSettingsPanel: Component = () => {
    const rec = readRecognitionState();
    return (
      <View testID="rw-recognition-settings" style={{ gap: 8, padding: 12, backgroundColor: token("background") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>AI 识别设置</Text>
        <View style={cardStyle()}>
          <Text style={{ fontSize: 13, color: token("foreground") }}>
            当前提供方: {rec.providers.length > 0 ? rec.providers.join(", ") : "无活跃识别模型"}
          </Text>
          <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
            待复核主体: {rec.needsReviewCount}
          </Text>
        </View>
      </View>
    );
  };

  const RecognitionStatusWidget: Component = () => {
    const rec = readRecognitionState();
    return (
      <Button
        testID="rw-status-widget"
        style={buttonStyle()}
        onPress={() => api.openToolWindow("subject_review", "right")}
      >
        <Text style={{ fontSize: 12, color: token("foreground") }}>
          AI 识别 待复核 {rec.needsReviewCount}
        </Text>
      </Button>
    );
  };

  const RecognizeOptionsPopover: Component = () => {
    const rec = readRecognitionState();
    return (
      <View testID="rw-recognize-options" style={{ width: 300, gap: 8, padding: 12, backgroundColor: token("popover") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("popover-foreground") }}>识别配置</Text>
        <Text style={{ fontSize: 12, color: token("muted-foreground") }}>
          模型状态: {rec.modelsLoaded ? "已加载" : "未加载（将使用降级模式）"}
        </Text>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <Button style={buttonStyle(true)} onPress={() => api.openDialog("quick_identify", PLUGIN_ID)}>
            <Text style={{ fontSize: 12, color: token("primary-foreground") }}>快速识图</Text>
          </Button>
          <Button style={buttonStyle()} onPress={() => api.openToolWindow("subject_review", "right")}>
            <Text style={{ fontSize: 12, color: token("foreground") }}>主体校核</Text>
          </Button>
        </View>
      </View>
    );
  };

  const QuickIdentifyDialog: Component = () => {
    const pathInput = signal("");
    const resultMsg = signal("请输入图片路径后执行快速识图");

    const runIdentify = () => {
      const raw = pathInput().trim();
      const cleaned =
        raw.length >= 2 && ((raw.startsWith('"') && raw.endsWith('"')) || (raw.startsWith("'") && raw.endsWith("'")))
          ? raw.slice(1, -1).trim()
          : raw;
      const res = PluginApi.quickIdentify(
        JSON.stringify({ path: cleaned }),
      ) as QuickIdentifyResult;
      const msg = res?.message || res?.status || "已完成";
      resultMsg.set(msg);
      api.notify(msg, !res?.ok && res?.status !== "no_model");
    };

    return (
      <View testID="rw-dialog-quick-identify" style={{ gap: 8, padding: 12, backgroundColor: token("card") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>快速识图</Text>
        <Input
          value={pathInput()}
          placeholder="图片路径"
          autoCapitalize="none"
          autoCorrect={false}
          onChange={(e) => pathInput.set(e.value)}
          style={{
            fontSize: 13,
            color: token("foreground"),
            backgroundColor: token("pitta-input"),
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("border"),
            borderRadius: 4,
            paddingHorizontal: 8,
            paddingVertical: 6,
          }}
        />
        <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{resultMsg()}</Text>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <Button style={buttonStyle(true)} onPress={runIdentify}>
            <Text style={{ fontSize: 12, color: token("primary-foreground") }}>开始识别</Text>
          </Button>
          <Button style={buttonStyle()} onPress={() => api.closeDialog()}>
            <Text style={{ fontSize: 12, color: token("foreground") }}>关闭</Text>
          </Button>
        </View>
      </View>
    );
  };

  const SpeciesCorrectDialog: Component = () => {
    const query = signal("");
    const results = signal<CatalogItem[]>(searchSpeciesCatalog("", 10));
    const feedback = signal("");

    const doSearch = (q: string) => {
      query.set(q);
      results.set(searchSpeciesCatalog(q, 10));
    };

    const applyCorrection = (item: CatalogItem) => {
      const res = PluginApi.mutateSubject(
        JSON.stringify({
          action: "correct",
          subjectIndex: 0,
          speciesCn: item.cnName,
          speciesLatin: item.latinName,
        }),
      ) as MutateResult;
      feedback.set(res?.message || item.cnName);
      api.notify(res?.message || "已修正为 " + item.cnName, !res?.ok);
    };

    return (
      <View testID="rw-dialog-species-correct" style={{ gap: 8, padding: 12, backgroundColor: token("card") }}>
        <Text style={{ fontSize: 14, fontWeight: "600", color: token("foreground") }}>修正物种</Text>
        <Input
          value={query()}
          placeholder="搜索中文名或拉丁名"
          autoCapitalize="none"
          autoCorrect={false}
          onChange={(e) => doSearch(e.value)}
          style={{
            fontSize: 13,
            color: token("foreground"),
            backgroundColor: token("pitta-input"),
            borderWidth: 0.5,
            borderStyle: "solid",
            borderColor: token("border"),
            borderRadius: 4,
            paddingHorizontal: 8,
            paddingVertical: 6,
          }}
        />
        <Scroll style={{ maxHeight: 220 }} contentStyle={{ gap: 4 }}>
          <Each of={results()} key={(item) => item.latinName}>
            {(item) => (
              <Button style={cardStyle()} onPress={() => applyCorrection(item())}>
                <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                  <Text style={{ fontSize: 13, color: token("foreground") }}>{item().cnName}</Text>
                  <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{item().latinName}</Text>
                </View>
              </Button>
            )}
          </Each>
        </Scroll>
        <Text style={{ fontSize: 12, color: token("muted-foreground") }}>{feedback()}</Text>
        <Button style={buttonStyle()} onPress={() => api.closeDialog()}>
          <Text style={{ fontSize: 12, color: token("foreground") }}>关闭</Text>
        </Button>
      </View>
    );
  };

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "subject_review",
    title: "校核",
    kind: "tool_window",
    placement: "right",
    order: 10,
    visibleWhen: "has_extension:recognize.*",
    render: SubjectReviewPanel,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "recognition_card",
    title: "物种识别",
    kind: "inspector_section",
    order: 10,
    visibleWhen: "has_extension:recognize.*",
    render: RecognitionCardPanel,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "recognition_settings",
    title: "AI 识别",
    kind: "settings_page",
    order: 20,
    visibleWhen: "has_extension:recognize.*",
    render: RecognitionSettingsPanel,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "recognition_status",
    title: "AI 识别",
    kind: "status_widget",
    order: 10,
    visibleWhen: "has_extension:recognize.*",
    render: RecognitionStatusWidget,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "recognize_options",
    title: "识别配置",
    kind: "popover",
    order: 10,
    visibleWhen: "has_extension:recognize.*",
    render: RecognizeOptionsPopover,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "quick_identify",
    title: "快速识图",
    render: QuickIdentifyDialog,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "species_correct",
    title: "修正物种",
    render: SpeciesCorrectDialog,
  });

  const readSelectionContext = () => {
    let selected = 0;
    let viewMode = "grid";
    try {
      const sh = api.shell() as { selectedCount?: unknown; selected?: unknown; viewMode?: unknown } | null;
      if (sh && typeof sh === "object") {
        if (typeof sh.selectedCount === "number") selected = sh.selectedCount;
        else if (typeof sh.selected === "number") selected = sh.selected;
        if (typeof sh.viewMode === "string") viewMode = sh.viewMode;
      } else {
        const snap = api.snapshot() as { selectedCount?: unknown; selected?: unknown; viewMode?: unknown } | null;
        if (snap && typeof snap === "object") {
          if (typeof snap.selectedCount === "number") selected = snap.selectedCount;
          else if (typeof snap.selected === "number") selected = snap.selected;
          if (typeof snap.viewMode === "string") viewMode = snap.viewMode;
        }
      }
    } catch {
      // Ignore bridge error and fall back to defaults.
    }
    return { selected, viewMode };
  };

  const dispatchRecognize = (kind: "RecognizeSelected" | "RecognizeAllUnrecognized") => {
    const res = api.dispatch(JSON.stringify({ kind })) as { ok?: boolean; started?: boolean; status?: string; message?: string; error?: string } | null;
    const msg = res?.message || res?.error || (kind === "RecognizeSelected" ? "已触发识别选中照片" : "已触发识别未识别照片");
    api.notify(msg, res?.ok === false && res?.status !== "no_model");
  };

  const runHeaderRecognize = () => {
    const { selected, viewMode } = readSelectionContext();
    dispatchRecognize(viewMode === "preview" || selected > 0 ? "RecognizeSelected" : "RecognizeAllUnrecognized");
  };

  const runSelectedOrAllRecognize = () => {
    const { selected } = readSelectionContext();
    dispatchRecognize(selected > 0 ? "RecognizeSelected" : "RecognizeAllUnrecognized");
  };

  const runSelectedRecognize = () => {
    dispatchRecognize("RecognizeSelected");
  };

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "recognize_main",
    label: "AI 识别",
    group: "HeaderPrimaryToolbar",
    priority: 1,
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_items",
    run: runHeaderRecognize,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "import_quick_identify",
    label: "快速识图",
    group: "HeaderImportMenu",
    shortcut: "Ctrl+Shift+Q",
    visibleWhen: "has_extension:recognize.*",
    run: () => api.openDialog("quick_identify", PLUGIN_ID),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "grid_recognize",
    label: "AI 识别",
    group: "GridActionBar",
    priority: 1,
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_items",
    run: runSelectedOrAllRecognize,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "preview_review",
    label: "校核",
    group: "PreviewBottomHud",
    shortcut: "Shift+R",
    priority: 30,
    visibleWhen: "has_extension:recognize.*",
    run: () => api.openToolWindow("subject_review", "right"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "ctx_recognize",
    label: "识别这一张",
    group: "PhotoContextMenu",
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_selection",
    run: runSelectedRecognize,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "ctx_correct_species",
    label: "修正物种",
    group: "PhotoContextMenu",
    shortcut: "Shift+K",
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_selection",
    run: () => api.openDialog("species_correct", PLUGIN_ID),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_recognize",
    label: "AI 物种识别",
    group: "CommandPalette",
    shortcut: "B",
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_items",
    run: runSelectedOrAllRecognize,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_needs_review",
    label: "快捷视图 待复核主体",
    group: "CommandPalette",
    visibleWhen: "has_extension:recognize.*",
    run: () => {
      const rec = readRecognitionState();
      api.notify("当前待复核主体: " + String(rec.needsReviewCount));
    },
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_open_review",
    label: "打开右栏主体校核面板",
    group: "CommandPalette",
    shortcut: "Alt+R",
    visibleWhen: "has_extension:recognize.*",
    run: () => api.openToolWindow("subject_review", "right"),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_quick_identify",
    label: "快速识图",
    group: "CommandPalette",
    shortcut: "Ctrl+Shift+Q",
    visibleWhen: "has_extension:recognize.*",
    run: () => api.openDialog("quick_identify", PLUGIN_ID),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "cmd_correct_species",
    label: "修正物种",
    group: "CommandPalette",
    shortcut: "Shift+K",
    visibleWhen: "has_extension:recognize.*",
    enableWhen: "has_selection",
    run: () => api.openDialog("species_correct", PLUGIN_ID),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "status_review_queue",
    label: "待复核",
    group: "StatusBarRight",
    visibleWhen: "has_extension:recognize.*",
    run: () => {
      const rec = readRecognitionState();
      const hits = searchSpeciesCatalog("", 5);
      api.notify("待复核 " + String(rec.needsReviewCount) + " 项，名录示例 " + String(hits.length) + " 种");
    },
  });
}
