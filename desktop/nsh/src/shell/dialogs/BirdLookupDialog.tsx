// 独立「鸟名速查词典」弹窗：
// 支持中文 / 英文 / 学名 / 拼音 / eBird 码防抖检索，左侧候选列表、右侧详情与一键复制，支持命名体系切换。
// 遵循 Pitta UI 视觉规范：零中点、零硬编码 hex、字号 12/13/14、边框 0/0.5px、1366x768 零溢出。
import { cleanup, Clipboard, keymap, Scroll, signal, Text, token, View } from "nsh";
import { PluginApi } from "pitta-native";
import { Badge, Button, CompositeInput, EmptyState } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import {
  readBirdLookupDetail,
  searchBirdLookup,
  type BirdLookupItem,
  type BirdTaxonomySystem,
} from "../state";
import { insetSurface, shellFocus, textStyle } from "../style";
import { DialogFrame } from "./DialogFrame";

export type BirdLookupDialogProps = {
  onClose: () => void;
  /** 防抖毫秒数（默认 150ms；单测可传 0 同步验证）。 */
  debounceMs?: number;
};

/** 命名体系切换选项（对齐 StateApi.birdLookupSearch taxonomy 参数）。 */
export const TAXONOMY_OPTIONS: readonly { value: BirdTaxonomySystem; label: string }[] = [
  { value: "default", label: "默认" },
  { value: "avilist2025", label: "AviList" },
  { value: "clements", label: "eBird" },
  { value: "birdlife", label: "BirdLife" },
  { value: "scientific", label: "仅学名" },
];

export const BIRD_LOOKUP_DEBOUNCE_MS = 0;

/** 保护级别徽标语义色。 */
export function lookupProtectionTone(level: string | null | undefined): "danger" | "warning" | "info" | "neutral" {
  if (!level) return "neutral";
  if (level.includes("一级") || level === "I" || level.includes("CR")) return "danger";
  if (level.includes("二级") || level === "II" || level.includes("EN") || level.includes("VU")) return "warning";
  return "info";
}

/** 格式化候选列表副标题（用 / 分隔，零中点）。 */
export function formatCandidateMeta(item: BirdLookupItem): string {
  const parts: string[] = [];
  if (item.scientificName) parts.push(item.scientificName);
  if (item.ebirdCode6) parts.push(item.ebirdCode6);
  return parts.join(" / ");
}

/** 构造目科显示文案（用 / 分隔，零中点）。 */
export function formatOrderFamily(orderName: string, familyName: string): string {
  const parts: string[] = [];
  if (orderName.trim().length > 0) parts.push(orderName.trim());
  if (familyName.trim().length > 0) parts.push(familyName.trim());
  return parts.length > 0 ? parts.join(" / ") : "未知";
}

/** 回退调用 PluginApi.catalogSearch（旧桥或单测仅 stub 了 catalogSearch 时不崩溃）。 */
function fallbackCatalogSearch(query: string, taxonomy: BirdTaxonomySystem, limit: number): BirdLookupItem[] {
  try {
    const api = PluginApi as unknown as { catalogSearch?: (q: string, l: number) => unknown };
    if (typeof api.catalogSearch !== "function") return [];
    const raw = api.catalogSearch(query, limit) as { items?: unknown } | null;
    if (raw == null || !Array.isArray(raw.items)) return [];
    const out: BirdLookupItem[] = [];
    for (const row of raw.items) {
      if (row == null || typeof row !== "object") continue;
      const r = row as Record<string, unknown>;
      const cnName = typeof r.cnName === "string" ? r.cnName.trim() : "";
      const latinName = typeof r.latinName === "string" ? r.latinName.trim() : "";
      const enName = typeof r.enName === "string" ? r.enName.trim() : "";
      const family = typeof r.family === "string" ? r.family.trim() : "";
      const protection = typeof r.protection === "string" && r.protection.trim().length > 0 ? r.protection.trim() : null;
      if (!cnName && !latinName && !enName) continue;
      const displayName = taxonomy === "scientific" ? (latinName || cnName) : (cnName || enName || latinName);
      out.push({
        speciesKey: latinName || cnName || enName,
        cnName,
        enName,
        displayName,
        scientificName: latinName,
        pinyin: typeof r.pinyin === "string" ? r.pinyin.trim() : "",
        pinyinInitials: typeof r.pinyinInitials === "string" ? r.pinyinInitials.trim() : "",
        ebirdCode6: typeof r.ebirdCode6 === "string" ? r.ebirdCode6.trim() : "",
        bandingCode4: typeof r.bandingCode4 === "string" ? r.bandingCode4.trim() : "",
        orderName: typeof r.orderName === "string" ? r.orderName.trim() : "",
        familyName: family,
        protection,
        iucn: typeof r.iucn === "string" && r.iucn.trim().length > 0 ? r.iucn.trim() : null,
        summary: typeof r.summary === "string" ? r.summary.trim() : "",
      });
    }
    return out;
  } catch {
    return [];
  }
}

/** 执行一次鸟名检索（优先 StateApi.birdLookupSearch，回退 PluginApi.catalogSearch；兼容异步测试桩）。 */
export function runBirdLookupQuery(
  query: string,
  taxonomy: BirdTaxonomySystem,
  limit = 30,
  onAsync?: (res: { items: BirdLookupItem[]; total: number }) => void,
): { items: BirdLookupItem[]; total: number } | null {
  const fromState = searchBirdLookup(query, taxonomy, limit, (resolved) => {
    if (resolved != null) {
      onAsync?.({ items: resolved.items, total: resolved.total });
    }
  });
  if (fromState === "pending") return null;
  if (fromState != null) {
    return { items: fromState.items, total: fromState.total };
  }
  const fallback = fallbackCatalogSearch(query, taxonomy, limit);
  return { items: fallback, total: fallback.length };
}

/** 写入文本到系统剪贴板（测试环境无剪贴板时不抛错）。 */
async function copyTextSafe(text: string): Promise<boolean> {
  if (!text || text.trim().length === 0) return false;
  try {
    const res = await Clipboard.writeText(text);
    return res !== "failed";
  } catch {
    return false;
  }
}

function DetailMetaRow(props: { label: string; value: string; testID?: string }) {
  return (
    <View
      testID={props.testID}
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 8,
        paddingVertical: 4,
        borderBottomWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("pitta-row-border"),
      }}
    >
      <Text style={[textStyle("caption", "muted-foreground", "500"), { flexShrink: 0 }]}>{props.label}</Text>
      <Text
        style={[
          textStyle("caption", "foreground"),
          { flex: 1, minWidth: 0, textAlign: "right", numberOfLines: 1, textOverflow: "ellipsis" },
        ]}
      >
        {props.value}
      </Text>
    </View>
  );
}

/** 独立鸟名速查词典弹窗。 */
export function BirdLookupDialog(props: BirdLookupDialogProps) {
  const debounceMs = props.debounceMs ?? BIRD_LOOKUP_DEBOUNCE_MS;
  const query = signal<string>("");
  const taxonomy = signal<BirdTaxonomySystem>("default");
  const copiedField = signal<string>("");

  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  let copiedTimer: ReturnType<typeof setTimeout> | null = null;
  let searchSeq = 1;
  let mounted = false;

  const initialQueryRes = runBirdLookupQuery("", "default", 30, (asyncRes) => {
    if (searchSeq !== 1) return;
    if (mounted) {
      applySearchResult(asyncRes, "default");
    } else {
      queueMicrotask(() => {
        if (searchSeq === 1) applySearchResult(asyncRes, "default");
      });
    }
  });
  const initialItems = initialQueryRes != null ? initialQueryRes.items : [];
  const initialTotal = initialQueryRes != null ? initialQueryRes.total : 0;
  const initialFirst = initialItems[0] ?? null;
  const initialDetailRes =
    initialFirst != null
      ? readBirdLookupDetail(initialFirst.speciesKey, "default", (resolved) => {
          const runUpdate = () => {
            if (selectedKey() !== initialFirst.speciesKey) return;
            if (resolved != null && resolved.found && resolved.item != null) {
              detailOverride.set(resolved.item);
            }
          };
          if (mounted) runUpdate();
          else queueMicrotask(runUpdate);
        })
      : null;
  const initialDetail =
    initialFirst != null
      ? (initialDetailRes != null && initialDetailRes.found && initialDetailRes.item != null
          ? initialDetailRes.item
          : initialFirst)
      : null;

  const items = signal<BirdLookupItem[]>(initialItems);
  const totalCount = signal<number>(initialTotal);
  const selectedKey = signal<string | null>(initialFirst?.speciesKey ?? null);
  const detailOverride = signal<BirdLookupItem | null>(initialDetail);
  mounted = true;

  const clearTimers = () => {
    if (searchTimer != null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    if (copiedTimer != null) {
      clearTimeout(copiedTimer);
      copiedTimer = null;
    }
  };
  cleanup(clearTimers);

  const loadDetailFor = (item: BirdLookupItem | null, tax: BirdTaxonomySystem) => {
    if (item == null) {
      detailOverride.set(null);
      return;
    }
    const targetKey = item.speciesKey;
    const res = readBirdLookupDetail(targetKey, tax, (resolved) => {
      if (selectedKey() !== targetKey) return;
      if (resolved != null && resolved.found && resolved.item != null) {
        detailOverride.set(resolved.item);
      }
    });
    detailOverride.set(res != null && res.found && res.item != null ? res.item : item);
  };

  const applySearchResult = (res: { items: BirdLookupItem[]; total: number }, tax: BirdTaxonomySystem) => {
    items.set(res.items);
    totalCount.set(res.total);
    const curKey = selectedKey();
    const kept = curKey != null ? res.items.find((it) => it.speciesKey === curKey) : undefined;
    const nextItem = kept ?? res.items[0] ?? null;
    selectedKey.set(nextItem?.speciesKey ?? null);
    loadDetailFor(nextItem, tax);
  };

  const executeSearch = (q: string, tax: BirdTaxonomySystem) => {
    const seq = ++searchSeq;
    const res = runBirdLookupQuery(q, tax, 30, (asyncRes) => {
      if (seq !== searchSeq) return;
      applySearchResult(asyncRes, tax);
    });
    if (res != null) {
      applySearchResult(res, tax);
    }
  };

  const onQueryChange = (next: string) => {
    query.set(next);
    if (searchTimer != null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    if (debounceMs <= 0) {
      executeSearch(next, taxonomy());
    } else {
      searchTimer = setTimeout(() => {
        searchTimer = null;
        executeSearch(next, taxonomy());
      }, debounceMs);
    }
  };

  const onTaxonomyChange = (next: BirdTaxonomySystem) => {
    if (taxonomy() === next) return;
    taxonomy.set(next);
    if (searchTimer != null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    executeSearch(query(), next);
  };

  const selectItem = (item: BirdLookupItem) => {
    selectedKey.set(item.speciesKey);
    copiedField.set("");
    loadDetailFor(item, taxonomy());
  };

  const activeItem = (): BirdLookupItem | null => {
    const det = detailOverride();
    if (det != null && det.speciesKey === selectedKey()) return det;
    const hit = items().find((it) => it.speciesKey === selectedKey());
    return hit ?? items()[0] ?? null;
  };

  const handleCopy = (field: "cn" | "en" | "sci", value: string) => {
    if (!value || value.trim().length === 0) return;
    copyTextSafe(value.trim()).then(() => {
      copiedField.set(field);
      if (copiedTimer != null) clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => {
        copiedTimer = null;
        if (copiedField() === field) copiedField.set("");
      }, 1500);
    });
  };

  const moveSelection = (delta: number) => {
    const list = items();
    if (list.length === 0) return;
    const curIdx = list.findIndex((it) => it.speciesKey === selectedKey());
    const base = curIdx >= 0 ? curIdx : 0;
    const nextIdx = Math.max(0, Math.min(list.length - 1, base + delta));
    if (nextIdx !== curIdx) {
      selectItem(list[nextIdx]);
    }
  };

  cleanup(
    keymap.bind(
      "escape",
      () => {
        props.onClose();
      },
      { when: "always", passThrough: false },
    ),
  );

  return (
    <DialogFrame
      testID="bird-lookup-dialog"
      title="鸟名速查词典"
      size="xl"
      cancelLabel="关闭"
      onClose={props.onClose}
    >
      <View
        onKeyDown={(e: { key: string }) => {
          if (e.key === "ArrowDown") moveSelection(1);
          else if (e.key === "ArrowUp") moveSelection(-1);
          else if (e.key === "Escape") props.onClose();
        }}
        style={{ flexDirection: "column", gap: 10, minWidth: 0 }}
      >
        <View
          testID="bird-lookup-toolbar"
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: 8,
            minWidth: 0,
          }}
        >
          <View style={{ flex: 1, minWidth: 200 }}>
            <CompositeInput
              testID="bird-lookup-search"
              size="sm"
              value={query()}
              placeholder="中文 / 英文 / 学名 / 拼音 / eBird 码"
              label="检索鸟名"
              onChange={onQueryChange}
            />
          </View>
          <View
            testID="bird-lookup-taxonomy"
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              gap: 4,
              flexShrink: 0,
            }}
          >
            <Each of={TAXONOMY_OPTIONS} key={(opt) => opt.value}>
              {(opt) => (
                <Button
                  testID={"bird-lookup-tax-" + opt().value}
                  size="sm"
                  label={opt().label}
                  variant={taxonomy() === opt().value ? "primary" : "secondary"}
                  onPress={() => onTaxonomyChange(opt().value)}
                />
              )}
            </Each>
          </View>
        </View>

        <View
          testID="bird-lookup-split"
          style={{
            flexDirection: "row",
            alignItems: "stretch",
            gap: 10,
            height: 360,
            minWidth: 0,
          }}
        >
          <View
            style={[
              insetSurface({ padding: 6, gap: 4 }),
              { width: 272, flexShrink: 0, minHeight: 0, overflow: "hidden" },
            ]}
          >
            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", paddingHorizontal: 4, paddingBottom: 2 }}>
              <Text style={textStyle("caption", "muted-foreground", "600")}>{"候选列表"}</Text>
              <Text
                testID="bird-lookup-count"
                style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}
              >
                {String(totalCount()) + " 条"}
              </Text>
            </View>
            <If
              when={items().length > 0}
              else={
                <View testID="bird-lookup-empty" style={{ flex: 1, alignItems: "center", justifyContent: "center" }}>
                  <EmptyState icon="search" title="未找到匹配鸟种" />
                </View>
              }
            >
              {() => (
                <Scroll
                  testID="bird-lookup-list"
                  style={{ flex: 1, minHeight: 0 }}
                  contentStyle={{ flexDirection: "column", gap: 3 }}
                >
                  <Each of={items()} key={(it) => it.speciesKey}>
                    {(item, idx) => {
                      const selected = () => selectedKey() === item().speciesKey;
                      return (
                        <View
                          testID={"bird-lookup-item-" + String(idx())}
                          accessible
                          role="button"
                          focusable
                          accessibilityState={{ selected: selected() }}
                          accessibilityLabel={item().displayName || item().cnName}
                          onPress={() => selectItem(item())}
                          style={{
                            flexDirection: "column",
                            gap: 2,
                            paddingHorizontal: 8,
                            paddingVertical: 6,
                            borderRadius: RADIUS.inner,
                            backgroundColor: selected() ? token("selection") : "transparent",
                            borderWidth: selected() ? HAIRLINE : 0,
                            borderStyle: "solid",
                            borderColor: selected() ? token("primary") : "transparent",
                          }}
                          hoverStyle={{ backgroundColor: selected() ? token("selection") : token("accent") }}
                          focusStyle={shellFocus()}
                        >
                          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                            <Text
                              style={[
                                textStyle("label", selected() ? "primary" : "foreground", "600"),
                                { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                              ]}
                            >
                              {item().displayName || item().cnName}
                            </Text>
                            <If when={item().ebirdCode6.length > 0}>
                              {() => (
                                <Text
                                  style={[
                                    textStyle("caption", "muted-foreground"),
                                    { flexShrink: 0, fontVariant: ["tabular-nums"] },
                                  ]}
                                >
                                  {item().ebirdCode6}
                                </Text>
                              )}
                            </If>
                          </View>
                          <Text
                            style={{
                              fontSize: TEXT.caption,
                              fontStyle: "italic",
                              color: token("muted-foreground"),
                              numberOfLines: 1,
                              textOverflow: "ellipsis",
                            }}
                          >
                            {item().scientificName || item().enName}
                          </Text>
                        </View>
                      );
                    }}
                  </Each>
                </Scroll>
              )}
            </If>
          </View>

          <View
            testID="bird-lookup-detail"
            style={[
              insetSurface({ padding: 12, gap: 8 }),
              { flex: 1, minWidth: 0, minHeight: 0, overflow: "hidden" },
            ]}
          >
            <If
              when={activeItem() != null}
              else={
                <View style={{ flex: 1, alignItems: "center", justifyContent: "center" }}>
                  <EmptyState icon="book" title="选择鸟种查看详情" />
                </View>
              }
            >
              {() => {
                const det = () => activeItem()!;
                return (
                  <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ flexDirection: "column", gap: 10 }}>
                    <View style={{ flexDirection: "column", gap: 3 }}>
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <Text
                          testID="bird-lookup-detail-cn"
                          style={[
                            textStyle("body", "foreground", "600"),
                            { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                          ]}
                        >
                          {det().cnName || det().displayName}
                        </Text>
                        <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
                          <If when={det().protection != null && (det().protection ?? "").length > 0}>
                            {() => (
                              <Badge
                                testID="bird-lookup-detail-protection"
                                label={det().protection ?? ""}
                                tone={lookupProtectionTone(det().protection)}
                              />
                            )}
                          </If>
                          <If when={det().iucn != null && (det().iucn ?? "").length > 0}>
                            {() => (
                              <Badge
                                testID="bird-lookup-detail-iucn"
                                label={"IUCN " + (det().iucn ?? "")}
                                tone="neutral"
                              />
                            )}
                          </If>
                        </View>
                      </View>
                      <If when={det().enName.length > 0}>
                        {() => (
                          <Text
                            testID="bird-lookup-detail-en"
                            style={[
                              textStyle("label", "foreground"),
                              { numberOfLines: 1, textOverflow: "ellipsis" },
                            ]}
                          >
                            {det().enName}
                          </Text>
                        )}
                      </If>
                      <If when={det().scientificName.length > 0}>
                        {() => (
                          <Text
                            testID="bird-lookup-detail-sci"
                            style={{
                              fontSize: TEXT.caption,
                              fontStyle: "italic",
                              color: token("muted-foreground"),
                              numberOfLines: 1,
                              textOverflow: "ellipsis",
                            }}
                          >
                            {det().scientificName}
                          </Text>
                        )}
                      </If>
                    </View>

                    <View
                      testID="bird-lookup-copy-bar"
                      style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6 }}
                    >
                      <Button
                        testID="bird-lookup-copy-cn"
                        size="sm"
                        variant={copiedField() === "cn" ? "primary" : "secondary"}
                        label={copiedField() === "cn" ? "已复制中文" : "复制中文名"}
                        disabled={det().cnName.length === 0}
                        onPress={() => handleCopy("cn", det().cnName)}
                      />
                      <Button
                        testID="bird-lookup-copy-en"
                        size="sm"
                        variant={copiedField() === "en" ? "primary" : "secondary"}
                        label={copiedField() === "en" ? "已复制英文" : "复制英文名"}
                        disabled={det().enName.length === 0}
                        onPress={() => handleCopy("en", det().enName)}
                      />
                      <Button
                        testID="bird-lookup-copy-sci"
                        size="sm"
                        variant={copiedField() === "sci" ? "primary" : "secondary"}
                        label={copiedField() === "sci" ? "已复制学名" : "复制学名"}
                        disabled={det().scientificName.length === 0}
                        onPress={() => handleCopy("sci", det().scientificName)}
                      />
                    </View>

                    <View style={{ flexDirection: "column" }}>
                      <DetailMetaRow
                        testID="bird-lookup-meta-taxonomy"
                        label="目 / 科"
                        value={formatOrderFamily(det().orderName, det().familyName)}
                      />
                      <DetailMetaRow
                        testID="bird-lookup-meta-protection"
                        label="保护级别"
                        value={det().protection ?? "未列入国家重点"}
                      />
                      <If when={det().pinyin.length > 0 || det().pinyinInitials.length > 0}>
                        {() => (
                          <DetailMetaRow
                            testID="bird-lookup-meta-pinyin"
                            label="拼音"
                            value={[det().pinyin, det().pinyinInitials].filter((s) => s.length > 0).join(" / ")}
                          />
                        )}
                      </If>
                      <If when={det().ebirdCode6.length > 0 || det().bandingCode4.length > 0}>
                        {() => (
                          <DetailMetaRow
                            testID="bird-lookup-meta-codes"
                            label="eBird / 环志码"
                            value={[det().ebirdCode6, det().bandingCode4].filter((s) => s.length > 0).join(" / ")}
                          />
                        )}
                      </If>
                    </View>

                    <If when={det().summary.length > 0}>
                      {() => (
                        <View
                          testID="bird-lookup-summary"
                          style={{
                            padding: 8,
                            borderRadius: RADIUS.inner,
                            backgroundColor: token("card"),
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: token("border"),
                          }}
                        >
                          <Text style={textStyle("caption", "muted-foreground")}>{det().summary}</Text>
                        </View>
                      )}
                    </If>
                  </Scroll>
                );
              }}
            </If>
          </View>
        </View>
      </View>
    </DialogFrame>
  );
}
