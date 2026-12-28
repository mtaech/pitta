// 内置观鸟插件：鸟类姿态标签（飞版 BIF）（com.pitta.ext.bird-pose-tagger）。
// 连接到 RunImageTaggers 命令，执行进程内姿态打标与飞版筛选。
import { Text, token, View, type Component } from "nsh";
import { PluginApi } from "pitta-native";
import { Button } from "../../../kit";
import { TEXT } from "../../../kit/tokens";
import { applyUiHostEffects, type PittaHostApi } from "../hostApi";

export const PLUGIN_ID = "com.pitta.ext.bird-pose-tagger";
export const LEGACY_ID = "pitta.bundled.bird-pose-tagger";

export function activateBirdPoseTagger(api: PittaHostApi): void {
  const runTaggers = () => {
    const res = api.dispatch(JSON.stringify({ kind: "RunImageTaggers" })) as {
      ok?: boolean;
      error?: string;
      message?: string;
    } | null;
    if (res && res.ok === false) {
      api.notify(res.error || "姿态打标失败", true);
    } else {
      api.notify(res?.message || "已触发飞版姿态打标");
    }
  };

  const filterInFlight = () => {
    try {
      const res = PluginApi.dispatchEvent(
        PLUGIN_ID,
        "pose_in_flight",
        JSON.stringify({ type: "click", id: "filter" }),
      ) as { ok?: boolean; error?: string; effects?: unknown[] } | null;
      if (res == null || res.ok === false) {
        api.notify(res?.error || "筛选飞版失败", true);
        return;
      }
      let notified = false;
      if (Array.isArray(res.effects) && res.effects.length > 0) {
        const nonFilterEffects = res.effects.filter(
          (e) =>
            !(
              e != null &&
              typeof e === "object" &&
              (e as { type?: unknown; action_id?: unknown }).type === "run_host_action" &&
              (e as { action_id?: unknown }).action_id === "filter.set"
            ),
        );
        notified = nonFilterEffects.some(
          (e) => e != null && typeof e === "object" && (e as { type?: unknown }).type === "notify",
        );
        if (nonFilterEffects.length > 0) {
          applyUiHostEffects(PLUGIN_ID, nonFilterEffects, {
            notify: (msg, isError) => api.notify(msg, isError),
          });
        }
      }
      if (!notified) {
        api.notify("已切换飞版筛选");
      }
    } catch (err) {
      api.notify(err instanceof Error ? err.message : "筛选飞版异常", true);
    }
  };

  const PoseInFlightSection: Component = () => (
    <View
      testID="builtin-pose-in-flight"
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 6,
        minWidth: 0,
      }}
    >
      <Text
        style={{
          flex: 1,
          minWidth: 0,
          fontSize: TEXT.caption,
          color: token("muted-foreground"),
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      >
        飞版姿态
      </Text>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
        <Button
          testID="builtin-pose-run-tagger"
          label="打标"
          variant="secondary"
          size="sm"
          onPress={runTaggers}
        />
        <Button
          testID="builtin-pose-filter-btn"
          label="筛选"
          variant="secondary"
          size="sm"
          onPress={filterInFlight}
        />
      </View>
    </View>
  );

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "pose_in_flight",
    title: "飞版 BIF 姿态标签",
    kind: "inspector_section",
    order: 100,
    render: PoseInFlightSection,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "pose.run_tagger",
    label: "运行飞版姿态打标",
    group: "CommandPalette",
    priority: 61,
    enableWhen: "has_selection",
    run: runTaggers,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "pose.filter_in_flight",
    label: "筛选飞版 BIF",
    group: "CommandPalette",
    priority: 60,
    run: filterInFlight,
  });
}
