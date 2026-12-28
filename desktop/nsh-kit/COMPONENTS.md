# Pitta 设计套件（nsh 0.10.1 TSX）

Pitta 设计套件位于 `desktop/nsh-kit`，只依赖 `nsh`、`nsh/base` 与 `theme.json`，不依赖 pitta-native。
`App.tsx` 挂载 `src/playground/Playground.tsx`，三列单屏，1366×768 内不滚动、不裁剪。
`src/playground/KeyboardStory.tsx` 是键盘行为测试用的小故事页。

## 常量与主题口径

写在 `src/kit/tokens.ts` 与 `src/kit/sizes.ts`，组件只读 `token()`，不写死颜色：

| 常量 | 值 | 用途 |
|---|---|---|
| `HAIRLINE` | `0.5` | 全部分隔线与边框宽度（对应 theme 的 `border-width`） |
| `TEXT.body` | `14` | 正文、md 按钮文字、输入文字、行标题 |
| `TEXT.label` | `13` | 分区标题、sm 按钮、页签、键值行键名 |
| `TEXT.caption` | `12` | 徽标、计数、弱化说明；最小字号，任何文本不低于 12 |
| `RADIUS.outer` | `8` | 外层容器（InsetGroup、弹窗、下拉浮层）；内层 `RADIUS.inner` 为 `4`，与外层内边距 4 同心 |
| `RADIUS.inner` | `4` | 按钮、输入框、分段、页签、行内控件（对应 theme 的 `radius`） |
| `RADIUS.pill` | `999` | 胶囊与圆形 |
| `CONTROL` | `sm 28`, `md 32`, `lg 36` | 控件高度 |
| `CONTROLS` | `rowHeight 44`, `headerHeight 40`, `statusBarHeight 24` | 行高与栏高 |
| `MOTION` | `{ duration: 250, easing: "ease-out" }` | 唯一允许的过渡参数；当前组件不使用动画 |
| `focusRing()` | `outlineWidth: 2, outlineColor: token("ring"), outlineStyle: "solid", outlineOffset: 1` | 键盘焦点环（焦点样式） |

## 组件

### Button

`import { Button } from "./src/kit"`（`src/kit/Button.tsx`）。基于 nsh/base `Button`。

| prop | 类型 | 默认 | 说明 |
|---|---|---|---|
| `label` | `string` | — | 按钮文字 |
| `icon` | `string` | — | 图标名（Icon 内置字形：check、close、plus、search、chevronDown、chevronRight、image、dot） |
| `hint` | `string` | — | 悬停提示，渲染为 `<Hint label>` 的 tooltip |
| `variant` | `"primary" \| "secondary" \| "ghost" \| "danger"` | `"secondary"` | primary：`primary` / `primary-foreground`；secondary：`pitta-button-secondary` + 0.5px `border`；ghost：透明底；danger：`pitta-danger` / `pitta-danger-foreground` |
| `size` | `"sm" \| "md"` | `"md"` | sm 高 28、13px 文字；md 高 32、14px 文字 |
| `disabled` | `boolean` | — | 禁用，`disabledStyle` 降为 0.5 不透明度 |
| `busy` | `boolean` | — | 忙碌（无障碍 `busy`），不含禁用语义 |
| `block` | `boolean` | — | `alignSelf: "stretch"` 占满父宽 |
| `testID` | `string` | — | 测试选择器 |
| `onPress` | `() => void` | — | 点击回调 |

- 状态：normal / hover（`pitta-primary-hover`、`pitta-button-secondary-hover`、`accent`、`destructive`）/ active（`pitta-primary-active`、`pitta-button-secondary-active`、`pitta-button-active`）/ disabled / busy / focus。
- 键盘：Tab 可聚焦，Space、Enter 触发 `onPress`（nsh/base Button 自带）。禁用时拒绝按压。
- 无障碍：role `button`，名称取内部文字；`disabled` → `accessibilityState.disabled`，`busy` → `accessibilityState.busy`；带 `hint` 时提供提示气泡。

### IconButton

`IconButtonProps = { icon: string; label: string; selected?; disabled?; size?: "sm"| "md"; testID?; onPress? }`。

- 外观：方形 28（sm）或 32（md），圆角 4；`selected` 时底 `selection`、0.5px `primary` 边框、图标 `primary`。
- 状态：hover（`accent`）、active（`pitta-button-active`）、selected、disabled（不透明度 0.4）、focus。
- 键盘：Tab 聚焦，Space、Enter 触发 `onPress`。
- 无障碍：role `button`，`accessibilityLabel = label`（必填），选中时 `accessibilityState.selected`，tooltip 为 `<Hint label>`。图标本身不进入无障碍树。

### Badge

`BadgeProps = { label?; children?; tone?: "neutral" | "primary" | "success" | "warning" | "danger" | "info"; testID? }`。

- 色调：neutral `muted` / `muted-foreground`；primary `selection` / `primary`；success `pitta-success` / `pitta-success-foreground`；warning `pitta-warning` / `pitta-warning-foreground`；danger `pitta-danger` / `pitta-danger-foreground`；info `pitta-info` / `pitta-info-foreground`。12pt、600 字重、高 ≥18、胶囊圆角。
- 状态：只读，无交互状态。
- 键盘：不可聚焦。
- 无障碍：`accessible`、role `text`、`accessibilityLabel = label`。

### Pill

`PillProps = { label: string; count?: number; selected?: boolean; onPress?: () => void; onRemove?: () => void; disabled?: boolean; testID?: string }`。

- 形态：高 24、左右 8、胶囊圆角、0.5px 边框（选中 `primary`，否则 `border`），底 `selection`（选中）或 `muted`（默认）；文字 12pt 600，计数 12pt 500。
- 传 `onPress` 时可点击（role `button`）；未传时为只读文本（role `text`）。传 `onRemove` 时左侧出现移除图标按钮（role `button`，名称 `Remove <label>`），只触发 `onRemove`，不触发 `onPress`。
- 状态：hover（`accent`）、active（`pitta-button-active`）、selected、disabled（不透明度 0.5）、focus 环。
- 键盘：可点击时 Tab 聚焦，Space / Enter 触发；移除按钮可 Tab 聚焦并激活。
- 无障碍：`accessibilityLabel` 为 `label` 或 `label count`；可点击时 `accessibilityState.selected`、`disabled`；只读时 role `text`。

### SegmentedControl

`SegmentedControlProps<T> = { options: { value: T; label: string; disabled?: boolean }[]; value: T; onChange?: (value: T) => void; block?: boolean; ariaLabel?: string; testID?: string }`。

- 外观：轨道底 `pitta-tab-track`、圆角 8、0.5px 边框、内边距 2；选中项底 `pitta-tab-active`、0.5px 边框、圆角 4、文字 13pt 600 `foreground`，未选中 `pitta-tab-fg` 500。
- 状态：hover（选中维持 tab-active，未选中 `accent`）、active（`pitta-button-active`）、disabled（不透明度 0.4）、focus 环。
- 键盘：各段可 Tab 聚焦；ArrowRight / ArrowDown 选中下一可用段，ArrowLeft / ArrowUp 选中上一可用段；禁用段被跳过；Space / Enter 选中当前段。首尾环绕。
- 无障碍：容器 role `tablist`，`accessibilityLabel` 取 `ariaLabel ?? "Segment"`；各段 role `tab`，`accessibilityLabel = label`，`accessibilityState = { selected, disabled }`。

### Tabs

`TabsProps<T> = { items: { value: T; label: string; count?: number; disabled?: boolean }[]; value: T; onChange?: (value: T) => void; ariaLabel?: string; testID?: string }`。

- 外观：横向排列、间距 16，底部 0.5px `border` 线；选中项文字 13pt 600 `foreground`，未选中 `pitta-tab-fg` 500；数量徽标 12pt 600，选中底 `selection`、字 `primary`，未选中底 `muted`；选中项底部 2px `primary` 下划线指示条。
- 状态：只读/选中，disabled 降为 0.4 不透明度；无 hover 背景（保持页面干净）。
- 键盘：各项可 Tab 聚焦；ArrowRight / ArrowLeft 在可用 tab 间移动并切换，Home / End 到首尾；Space / Enter 选中当前项。
- 无障碍：容器 role `tablist`，`accessibilityLabel = ariaLabel ?? "Tabs"`；各项 role `tab`，名称 `label` 或 `label count`（带数量），`accessibilityState = { selected, disabled }`。

### ToggleRow

`ToggleRowProps = { label: string; description?: string; checked: boolean; onChange?: (checked: boolean) => void; disabled?: boolean; rowPress?: boolean; testID?: string }`。

- 外观：一行最小高 44、内边距 12/8、行内圆角 4；左侧标题 14pt `foreground`，说明 12pt `muted-foreground`；右侧 nsh/base `Switch`（轨道 34×20，开为 `primary`、关为 `pitta-switch`；滑块 16×16，开为 `primary-foreground`、关为 `pitta-switch-thumb`）。
- 状态：整行 hover `accent`、focus 内侧 2px `ring` 环、disabled 不透明度 0.5。
- 键盘：`rowPress`（默认 true）时整行可聚焦，Space / Enter 切换；内嵌 Switch 也是独立 Tab 停靠点，Space / Enter 切换。`rowPress={false}` 时只有 Switch 可交互。
- 无障碍：整行 role `button`，`accessibilityLabel = label`，`accessibilityState = { checked, disabled }`，`accessibilityValue.text = "on" | "off"`；Switch role `switch`，名称 `label`，`checked` 状态。

### SliderRow

`SliderRowProps = { label: string; value: number; min?: number; max?: number; step?: number; valueText?: string; defaultValue?: number; onReset?: () => void; onChange?: (value: number) => void; disabled?: boolean; testID?: string }`。

- 外观：标签 13pt `foreground`，值 12pt `muted-foreground` 等宽数字（`text-testID-value`）；滑杆轨道 `pitta-slider` 高 4、配 `primary` 范围段与 14px `primary` 圆形滑块；传入 `defaultValue` 与 `onReset` 时右侧出现 `Reset <label>` 文本按钮（12pt `primary`）。
- 状态：hover / active（Reset 按钮底 `accent` / `pitta-button-active`）、disabled、focus 环。
- 键盘：滑块为 Tab 停靠点，Left / Right 按 `step` 增减，Home / End 到两端（nsh/base Slider）。
- 无障碍：名称 `label`，role `adjustable`，`accessibilityValue` 报当前值；Reset 按钮 role `button`，名称 `Reset <label>`。

### CompositeInput

`CompositeInputProps = { value: string; placeholder?: string; onChange?: (value: string) => void; width?: number; disabled?: boolean; label?: string; testID?: string }`。

- 外观：高 32、圆角 4、0.5px `pitta-input` 边框、底 `pitta-button`；左侧 14px 搜索图标；输入文字 13pt `foreground`，占位符 `muted-foreground`；有内容时右侧显示清除按钮（关闭图标），为空时显示 `/` 提示符。
- 状态：聚焦时容器边框变 `ring`（`focusWithinStyle`）；清除按钮 hover `accent`、active `pitta-button-active`、focus 环；disabled 不透明度 0.5。
- 键盘：Tab 到输入框直接输入；按 Esc 在非空时清空并保持焦点；清除按钮可 Tab 聚焦，Space / Enter 清空并把焦点还给输入框。
- 无障碍：输入框 role `search`（nsh/base Input 输入），名称 `label ?? placeholder ?? "Search"`；清除按钮 role `button`，名称 `Clear` 或 `Clear <label>`；testID 结构：`<testID>`、`<testID>-input`、`<testID>-clear`。

### KeyValueRow

`KeyValueRowProps = { label: string; value: string; onPress?: () => void; disabled?: boolean; testID?: string }`。

- 外观：左右两端对齐，键 13pt `muted-foreground`，值 14pt `foreground` 右对齐；最小高 36、内边距 12/6、圆角 4。
- 状态：传 `onPress` 时可点，hover `accent`、active `pitta-button-active`、focus 环、disabled 不透明度 0.5；否则为静态文本。
- 键盘：可点时 Tab 聚焦，Space / Enter 触发 `onPress`。
- 无障碍：可点时 role `button`，`accessibilityLabel = "<label>: <value>"`，`accessibilityState.disabled`；不可点时不进入无障碍树（普通文本）。

### InsetGroup / GroupRow

`InsetGroupProps = { children?; inset?; lastDivider?; testID?; ariaLabel? }`；`GroupRowProps = { children?; divider?: boolean; dividerInset?: number; testID? }`。

- 外观：分组盒底 `pitta-group-box`、0.5px `border` 边框、外圆角 8（`RADIUS.outer`）、上下内边距 4、`overflow: hidden`；组内行用 4（`RADIUS.inner`）圆角，形成同心。
- 行间分隔：`GroupRow` 在行底画 0.5px `pitta-row-border` 分隔线，左右各内缩 12（`dividerInset` 可调），`divider={false}` 省略（通常最后一行）。
- 状态：无自身交互状态。
- 键盘：组本身不可聚焦，交互由组内行提供。
- 无障碍：`InsetGroup` 为 role `group`，名称 `ariaLabel ?? "Group"`。

### Dropdown

`DropdownOption<T> = { value: T; label: string; disabled?: boolean; destructive?: boolean }`；`DropdownProps<T> = { items: DropdownOption<T>[]; value?: T; onChange?: (value: T) => void; label?: string; placeholder?: string; disabled?: boolean; width?: number; trailing?: DropdownOption<string>[]; onTrailingSelect?: (value: string) => void; testID?: string }`。基于 nsh/base `Menu` + `MenuItem`。

- 外观：触发器高 32、圆角 4、底 `pitta-button`、0.5px `pitta-input` 边框；左侧可选小标签（12pt `muted-foreground`）、当前值（13pt，有值 `foreground` 500，无值 `muted-foreground` 400）与 `chevronDown` 图标；浮层底 `popover`、圆角 8、0.5px `border`、最小宽 160、最大宽 320；选中项前显示 `check` 图标并带 `selection` 底；`trailing` 项位于分隔线之后，`destructive` 用 `pitta-danger` 文字。
- 状态：触发器 hover `pitta-button-hover`、active `pitta-button-active`、disabled 不透明度 0.5、focus 环；菜单项 hover `accent`、checked `selection`、disabled 不透明度 0.4。
- 键盘：Space / Enter 打开菜单，Up / Down 移动高亮，Enter 选中，Esc 关闭（Menu 自带）；选中后菜单关闭，触发器文案更新。
- 无障碍：触发器 role `button`，名称 `"<label>: <当前值>"`（无 label 时只有值），`accessibilityState = { hasPopup: true, disabled }`，展开时 `expanded`；菜单项 role `menuitemcheckbox`（带 checked）或 `menuitem`（trailing 项）。testID：`<testID>-trigger`。

### EmptyState

`EmptyStateProps = { icon?: string; title: string; description?: string; action?: JSX.Element; testID?: string }`。

- 外观：居中列，图标在 40×40、圆角 8、底 `muted` 的盒子中（14px 图标 `muted-foreground`）；标题 14pt 600 `foreground`，说明 13pt `muted-foreground`、最大宽 280；可选操作按钮在下方。
- 状态：静态占位；内部 `action` 可为任意可交互控件。
- 键盘：本身不可聚焦；操作按钮可聚焦。
- 无障碍：role `status`，名称 `title` 或 `title. description`，变化时由屏幕阅读器播报；操作按钮保持自身角色。

### Modal

`ModalProps = { open: boolean; title: string; description?: string; children?: JSX.Element; actions?: JSX.Element; width?: number; onClose?: () => void; role?: "dialog" | "alertdialog"; testID?: string }`。基于 nsh/base `Dialog`。

- 外观：遮罩底 `pitta-overlay`；面板底 `popover`、0.5px `border`、圆角 8、内边距 16、宽 420（`maxWidth: 92%`）；顶部投影 `boxShadow: 0 6 24 token(pitta-overlay)`；标题 14pt 600、`role="header"` 级别 1，说明 13pt `muted-foreground`；内容区 gap 8；底部操作区右对齐 gap 8。`animation="none"`。
- 状态：受控 `open`；关闭（确定、取消、Esc、遮罩点击）时调用 `onClose`。
- 键盘：打开后焦点进入弹窗，Tab 在弹窗内循环，关闭后焦点归还触发元素；Esc 或点击遮罩关闭（nsh/base Dialog 自带）。
- 无障碍：role `dialog`（默认）或 `alertdialog`；`accessibilityLabel = title`，`accessibilityDescription = description`。testID：`<testID>` 为内容 View，遮罩为 `<testID>-backdrop`。

### Tooltip（Hint）

`TooltipProps = { label: string; delay?: number; placement?: "top" | "bottom" | "left" | "right"; open?: boolean; onOpenChange?: (event: { open: boolean }) => void; testID?: string }`。

用法：给元素的 `tooltip` 属性传入 `<Hint label="…" />`（例如 `<Button hint="…" />`、`<IconButton label="…" />` 自动添加）。

- 外观：底 `popover`、0.5px `border`、圆角 4、内边距 8/5、最大宽 240，文字 12pt `popover-foreground`，无箭头、无动画。
- 状态：悬停延迟（默认 400ms）后显示，键盘聚焦立即显示，离开或按下后消失；可受控 `open`。
- 无障碍：气泡文字作为提示，带 `testID` 时可断言；触发元素的 `accessibilityLabel` 仍负责命名。

### Icon

`IconProps = { name: string; size?: number; color: string }`。16 单位网格上的几何笔画拼出的线性图标，只使用传入的主题色；`accessible={false}`，不进入无障碍树。内置字形：`dot`、`check`、`close`、`chevronDown`、`chevronRight`、`plus`、`search`、`image`。

## Playground 与测试

- 演示：`App.tsx` → `src/playground/Playground.tsx`（三列：左 Buttons / Icon buttons / SegmentedControl / Pills；中 CompositeInput / Dropdown / Tabs / KeyValueRow / Badge；右 InsetGroup（ToggleRow、SliderRow）/ EmptyState；Modal 由 Import folder 打开）。
- 键盘测试用 `src/playground/KeyboardStory.tsx`（只含一组 ToggleRow / SliderRow，保证全部在首屏 Tab 顺序内）。
- 每个组件一个测试文件：`Button.test.tsx`、`IconButton.test.tsx`、`Badge.test.tsx`、`Pill.test.tsx`、`SegmentedControl.test.tsx`、`Tabs.test.tsx`、`ToggleRow.test.tsx`、`SliderRow.test.tsx`、`CompositeInput.test.tsx`、`KeyValueRow.test.tsx`、`InsetGroup.test.tsx`、`Dropdown.test.tsx`、`EmptyState.test.tsx`、`Modal.test.tsx`、`Tooltip.test.tsx`；`Layout.test.tsx` 校验 1366×768 与 1024×600 无溢出、三档字号、同心圆角与 token 颜色。
