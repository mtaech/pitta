import { signal, Text, token, View } from "nsh";
import { Input } from "nsh/base";
import { keymapDispatcher } from "./shell/keymap";
import type { KeyContext } from "./shell/keymap";

/** 叠层顺序：全局在最底，PhotoBrowser 是最常用的常驻上下文。 */
const CONTEXT_ORDER: KeyContext[] = [
  "Global",
  "PhotoBrowser",
  "CropOverlay",
  "SubjectReview",
  "ImportGrid",
  "QuickIdentifyDialog",
  "QuickIdentifyModal",
  "ImportDialog",
];

const last = signal("尚未按键");
const stackText = signal("Global > PhotoBrowser");
const typed = signal("");

keymapDispatcher.reset();
keymapDispatcher.push("PhotoBrowser");
keymapDispatcher.onAction((info) => last.set(`${info.action} (${info.context})`));
keymapDispatcher.registerActionHandler("OpenSettings", () => last.set("OpenSettings"));
keymapDispatcher.mount();

function activate(context: KeyContext) {
  keymapDispatcher.reset();
  if (context !== "Global") {
    keymapDispatcher.push("PhotoBrowser");
    if (context !== "PhotoBrowser") keymapDispatcher.push(context);
  }
  stackText.set(keymapDispatcher.stack().join(" > "));
  last.set(`上下文: ${context}`);
}

export function Playground() {
  return (
    <View style={{ flex: 1, padding: 16, gap: 12, backgroundColor: token("background") }}>
      <Text role="header" accessibilityLevel={1} style={{ fontSize: 18, fontWeight: "600", color: token("foreground") }}>
        Pitta Keymap
      </Text>
      <Text testID="stack" style={{ fontSize: 12, color: token("muted-foreground") }}>
        {stackText()}
      </Text>
      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
        {CONTEXT_ORDER.map((c) => (
          <View
            testID={`ctx-${c}`}
            role="button"
            accessibilityLabel={`上下文 ${c}`}
            onPress={() => activate(c)}
            style={{ paddingHorizontal: 10, paddingVertical: 6, borderWidth: 0.5, borderColor: token("border"), borderRadius: 4 }}
          >
            <Text style={{ fontSize: 12, color: token("foreground") }}>{c}</Text>
          </View>
        ))}
      </View>
      <Input testID="search" value={typed()} placeholder="搜索框" onChange={(e) => typed.set(e.value)} />
      <Text testID="last" style={{ fontSize: 13, color: token("foreground") }}>
        {last()}
      </Text>
    </View>
  );
}
