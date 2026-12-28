# nsh-keymap 键位分发器与键位表

独立 playground，验证 nsh 0.10.1 的键位表与上下文隔离方案，之后并入 `desktop/nsh/src/shell/keymap/`。

## 为什么不用 ActionKeymap 上下文绑定

nsh 0.10.1 的 `keymap.load` / `keymap.bind(key, action, { context })` 的上下文绑定在运行时无效：平台侧 `Keymap::find_with` 不识别 context，`nsh/keymap` 只会把「空上下文链下能解析出 handler 的根级绑定」送进平台表。所以 138 条键位、116 个动作要用手动分发器实现上下文隔离。

## 产物

```
desktop/nsh-keymap/
  App.tsx                     playground 入口，mount() 挂载 src/playground.tsx
  src/playground.tsx          上下文切换按钮、输入框、当前动作显示
  src/shell/keymap/
    actions.ts                116 个动作名 + 分组（自动生成）
    bindings.ts               138 条绑定 + 8 个上下文（自动生成）
    dispatcher.ts             上下文栈、根级 keymap.bind 注册、动作订阅
    dispatcher.test.ts        分发器与数据表单测
    index.ts                  对外导出
  Keymap.test.tsx             nsh test 的真实按键与输入框测试
  scripts/extract-keymap.py   从 photo-ui 源码重新生成动作表与键位表
```

数据来源：`desktop/crates/photo-ui/src/actions.rs`（116 个动作）与 `app.rs::register_keybindings`（138 条 `KeyBinding::new`）。重新生成：

```sh
cd desktop/nsh-keymap
python3 scripts/extract-keymap.py ../crates/photo-ui/src .
```

## 上下文

`Global` 在最底，其余 7 个叠层上下文按需压在 `PhotoBrowser` 之上：

`PhotoBrowser`、`CropOverlay`、`SubjectReview`、`ImportGrid`、`QuickIdentifyDialog`、`QuickIdentifyModal`、`ImportDialog`。

解析规则：从栈顶到栈底找第一个对当前按键有绑定的上下文；未命中返回 null。`Global` 里只有 `escape`、`ctrl-k`、`ctrl-shift-p`、`ctrl-shift-q`、`ctrl-shift-x`、`ctrl-,`。

## 分发器 API

```ts
import { keymapDispatcher, createKeymapDispatcher } from "./shell/keymap";

keymapDispatcher.push("SubjectReview");     // 叠层上下文置顶
keymapDispatcher.pop();                    // 弹出栈顶
keymapDispatcher.reset();                  // 只留 Global
keymapDispatcher.registerActionHandler("Rate1", (info) => { /* 执行评分 */ });
const off = keymapDispatcher.onAction((info) => console.log(info.action, info.context));
keymapDispatcher.mount();                  // 用根级 keymap.bind 注册全部按键（返回解除函数）
```

- `mount()` 对每个绑定过的按键调用一次 `keymap.bind(key, handler, { when: "notEditing", passThrough: true })`。`notEditing` 保证焦点在输入框时不触发单键快捷键；`passThrough` 让按键继续给输入框和下层处理。
- `dispatch(keystroke)` 只在当前上下文栈命中动作时执行处理器并返回 `{ matched: true, action, context }`；未命中返回 `{ matched: false }`，按键照常下沉。
- 键位字符串从 Rust 的 `ctrl-shift-b` 形式转成 nsh 的 `ctrl+shift+b`（`toNshKeystroke`）。
- `registerActionHandler` 可给同一动作登记多个处理器；`onAction` 监听所有执行到的动作。
- 键位表未在 `app.rs` 绑定键位的 13 个动作（`RunImageTaggers`、`ToggleRegionSelect` 等）只能通过 `runAction(name)` 从按钮/菜单触发；6 个 `QuickIdentifyDialog` 绑定当前无处理器。

## 并入 desktop/nsh/src/shell/keymap/

1. 把 `src/shell/keymap/*.ts`（`actions.ts`、`bindings.ts`、`dispatcher.ts`、`index.ts`）整体拷到 `desktop/nsh/src/shell/keymap/`，保持相对导入不变。
2. 从 `desktop/nsh/src/shell/keymap/index.ts` 导出 `keymapDispatcher`、`createKeymapDispatcher`、`KeyContext`、各动作类型。
3. 在应用根部（`desktop/nsh/App.tsx` 或壳层初始化模块）调用一次 `keymapDispatcher.mount()`，并注册真实动作处理器（例如每个响应动作的 store 方法）。
4. 视图层按模式变化更新上下文栈：切到校核台 push `SubjectReview`、关闭时 pop；打开导入工作区 push `ImportDialog` / `ImportGrid`；打开快速识图弹窗 push `QuickIdentifyModal` / `QuickIdentifyDialog`；进入裁切 push `CropOverlay`。规则与 `app.rs` 的 `root_key_context` 一致。
5. 直接调用入口（工具栏按钮、右键菜单、弹窗按钮）改用 `keymapDispatcher.runAction("ActionName")`，不再依赖 nsh 的 action 上下文。
6. 把 `src/shell/keymap/dispatcher.test.ts` 一并带过去，再加壳层视图的 nsh test。

## 验证

```sh
source ~/local/nsh-deps/setup-env.sh
export PATH=$HOME/.local/bin:$PATH
cd desktop/nsh-keymap
nsh check
nsh test
```
