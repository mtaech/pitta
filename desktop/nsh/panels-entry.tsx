// 面板组件测试入口：用真实 StateApi 订阅事件驱动左栏资源与右栏信息面板。
import { mount, View, signal, cleanup } from "nsh";
import { Window } from "nsh/desktop";
import { StateApi } from "pitta-native";
import { InfoPanel } from "./src/shell/panels/InfoPanel";
import { LeftExplorerPanel } from "./src/shell/panels/LeftExplorerPanel";
import { normalizeSnapshot, mergeSnapshots, type Snapshot } from "./src/shell/state";

function readSnapshot(): Snapshot {
  try {
    return normalizeSnapshot(StateApi.snapshot() as Partial<Snapshot>);
  } catch {
    return normalizeSnapshot({});
  }
}

function readShell(): Snapshot {
  const base = readSnapshot();
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    const raw = typeof api.shell === "function" ? api.shell() : null;
    if (raw == null) return base;
    return mergeSnapshots(base, raw as Partial<Record<string, unknown>>);
  } catch {
    return base;
  }
}

function Root() {
  const snap = signal<Snapshot>(readShell());
  const sub = StateApi.subscribe();
  (async () => {
    while (true) {
      try {
        const ev = await sub.next();
        if (!ev) return;
        snap.set(readShell());
      } catch {
        return;
      }
    }
  })();
  cleanup(() => {
    try {
      sub.stop();
    } catch {
      // 退订失败忽略
    }
  });
  return (
    <Window id="main">
      <View testID="panels-entry" style={{ flex: 1, flexDirection: "row", backgroundColor: "#151716" }}>
        <View testID="left-slot" style={{ width: 200, height: 600 }}>
          <LeftExplorerPanel snapshot={snap()} />
        </View>
        <View testID="right-slot" style={{ width: 260, height: 600 }}>
          <InfoPanel snapshot={snap()} />
        </View>
      </View>
    </Window>
  );
}

mount(Root);
