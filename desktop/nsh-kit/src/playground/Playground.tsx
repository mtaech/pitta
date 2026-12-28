import { signal, Text, token, View } from "nsh";
import type { JSX } from "nsh";
import {
  Badge,
  Button,
  CompositeInput,
  Dropdown,
  EmptyState,
  GroupRow,
  IconButton,
  InsetGroup,
  KeyValueRow,
  Modal,
  Pill,
  SegmentedControl,
  SliderRow,
  Tabs,
  ToggleRow,
} from "../kit";
import { HAIRLINE, RADIUS, TEXT } from "../kit/tokens";

function Section(props: { title: string; children?: JSX.Element }) {
  return (
    <View style={{ gap: 6 }}>
      <Text role="header" accessibilityLevel={2} style={{ fontSize: TEXT.label, fontWeight: "600", color: token("muted-foreground") }}>
        {props.title}
      </Text>
      {props.children}
    </View>
  );
}

/**
 * 设计套件演示页：三列单屏布局，1366×768 内不滚动、不溢出。
 * 状态都在本组件，交互只改本地信号与右上角的 last action 文本。
 */
export function Playground() {
  const lastAction = signal("none");
  const query = signal("");
  const segment = signal<"all" | "picked" | "rejected">("all");
  const tab = signal<"info" | "adjust" | "review">("info");
  const sort = signal<"name" | "time" | "size">("name");
  const filters = signal<{ id: string; label: string; count: number; on: boolean }[]>([
    { id: "raw", label: "RAW", count: 12, on: true },
    { id: "picked", label: "Picked", count: 3, on: false },
    { id: "rated", label: "Rated 4+", count: 7, on: false },
  ]);
  const exposure = signal(0);
  const clarity = signal(0);
  const showRecursive = signal(true);
  const showThumbnails = signal(false);
  const modalOpen = signal(false);

  return (
    <View style={{ flex: 1, padding: 16, gap: 12, backgroundColor: token("background") }}>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
        <Text role="header" accessibilityLevel={1} style={{ fontSize: TEXT.body, fontWeight: "600", color: token("foreground") }}>
          Pitta Kit
        </Text>
        <Badge label="v0.1" />
        <View style={{ flex: 1 }} />
        <Pill testID="pill-click" label="Quick" count={2} onPress={() => lastAction.set("pill")} />
        <Text testID="last-action" style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
          {lastAction()}
        </Text>
      </View>

      <View style={{ flexDirection: "row", gap: 16, flex: 1 }}>
        <View style={{ flex: 1, gap: 16 }}>
          <Section title="Buttons">
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
              <Button testID="btn-primary" label="Apply" variant="primary" onPress={() => lastAction.set("primary")} />
              <Button testID="btn-secondary" label="Cancel" variant="secondary" onPress={() => lastAction.set("secondary")} />
              <Button testID="btn-ghost" label="More" variant="ghost" onPress={() => lastAction.set("ghost")} />
              <Button testID="btn-danger" label="Delete" variant="danger" onPress={() => lastAction.set("danger")} />
            </View>
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
              <Button testID="btn-disabled" label="Disabled" disabled onPress={() => lastAction.set("disabled")} />
              <Button testID="btn-busy" label="Saving" variant="primary" busy onPress={() => lastAction.set("busy")} />
              <Button testID="btn-small" label="Small" size="sm" onPress={() => lastAction.set("small")} />
            </View>
          </Section>

          <Section title="Icon buttons">
            <View style={{ flexDirection: "row", gap: 4 }}>
              <IconButton testID="ib-plus" icon="plus" label="Add" onPress={() => lastAction.set("plus")} />
              <IconButton testID="ib-star" icon="check" label="Favorite" selected onPress={() => lastAction.set("favorite")} />
              <IconButton testID="ib-off" icon="close" label="Close" disabled onPress={() => lastAction.set("close")} />
            </View>
          </Section>

          <Section title="SegmentedControl">
            <SegmentedControl
              testID="seg"
              ariaLabel="Review filter"
              value={segment()}
              options={[
                { value: "all", label: "All" },
                { value: "picked", label: "Picked" },
                { value: "rejected", label: "Rejected", disabled: true },
              ]}
              onChange={(v) => {
                segment.set(v);
                lastAction.set("segment:" + v);
              }}
            />
            <Text testID="segment-value" style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
              {segment()}
            </Text>
          </Section>

          <Section title="Pills">
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
              <Pill testID="pill-all" label="All" count={128} selected={segment() === "all"} onPress={() => segment.set("all")} />
              <Pill testID="pill-picked" label="Picked" count={19} selected={segment() === "picked"} onPress={() => segment.set("picked")} />
              <Pill testID="pill-rate" label="Rating" count={4} />
            </View>
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
              <Each of={filters()} key={(f) => f.id}>
                {(filter) => (
                  <Pill
                    label={filter().label}
                    count={filter().count}
                    selected={filter().on}
                    onRemove={() => filters.update((all) => all.filter((f) => f.id !== filter().id))}
                  />
                )}
              </Each>
            </View>
          </Section>
        </View>

        <View style={{ flex: 1, gap: 16 }}>
          <Section title="CompositeInput">
            <View style={{ maxWidth: 320 }}>
              <CompositeInput testID="search" value={query()} placeholder="Search species" onChange={query.set} />
            </View>
            <Text testID="query-value" style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
              {query() === "" ? "empty" : query()}
            </Text>
          </Section>

          <Section title="Dropdown">
            <Dropdown
              testID="sort"
              label="Sort"
              value={sort()}
              onChange={(v) => {
                sort.set(v);
                lastAction.set("sort:" + v);
              }}
              items={[
                { value: "name", label: "File name" },
                { value: "time", label: "Capture time" },
                { value: "size", label: "File size" },
              ]}
              trailing={[{ value: "delete", label: "Delete preset", destructive: true }]}
              onTrailingSelect={(v) => lastAction.set(v)}
            />
            <Text testID="sort-value" style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
              {sort()}
            </Text>
          </Section>

          <Section title="Tabs">
            <Tabs
              testID="tabs"
              ariaLabel="Right panel"
              value={tab()}
              onChange={(v) => tab.set(v)}
              items={[
                { value: "info", label: "Info", count: 8 },
                { value: "adjust", label: "Adjust", count: 2 },
                { value: "review", label: "Review", count: 3 },
              ]}
            />
            <Text testID="tab-value" style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
              {tab()}
            </Text>
          </Section>

          <Section title="KeyValueRow">
            <InsetGroup testID="kv-group" ariaLabel="Details">
              <GroupRow>
                <KeyValueRow label="File name" value="DSCF1234.RAF" />
              </GroupRow>
              <GroupRow>
                <KeyValueRow label="Camera" value="Fujifilm X-T5" />
              </GroupRow>
              <GroupRow divider={false}>
                <KeyValueRow label="Volume" value="80%" onPress={() => lastAction.set("volume")} />
              </GroupRow>
            </InsetGroup>
          </Section>

          <View style={{ flexDirection: "row", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
            <Badge label="Confirmed" tone="success" />
            <Badge label="Needs review" tone="warning" />
            <Badge label="Unrecognized" tone="danger" />
            <Badge label="Info" tone="info" />
            <Badge label="Selected" tone="primary" />
            <Badge label="3 new" />
          </View>
        </View>

        <View style={{ flex: 1, gap: 16 }}>
          <Section title="InsetGroup">
            <InsetGroup testID="group" ariaLabel="Settings">
              <GroupRow>
                <ToggleRow testID="toggle-recursive" label="Include subfolders" checked={showRecursive()} onChange={showRecursive.set} />
              </GroupRow>
              <GroupRow>
                <ToggleRow testID="toggle-thumbs" label="Show thumbnails" description="Cache thumbnails for faster browsing" checked={showThumbnails()} onChange={showThumbnails.set} />
              </GroupRow>
              <GroupRow>
                <SliderRow
                  testID="exposure"
                  label="Exposure"
                  value={exposure()}
                  valueText={(exposure() > 0 ? "+" : "") + exposure().toFixed(1) + " EV"}
                  step={0.5}
                  defaultValue={0}
                  onReset={() => exposure.set(0)}
                  onChange={(v) => exposure.set(Math.round(v * 10) / 10)}
                />
              </GroupRow>
              <GroupRow divider={false}>
                <SliderRow testID="clarity" label="Clarity" value={clarity()} valueText={clarity() + "%"} min={-100} max={100} step={1} onChange={(v) => clarity.set(Math.round(v))} />
              </GroupRow>
            </InsetGroup>
          </Section>

          <Section title="EmptyState">
            <View style={{ borderWidth: HAIRLINE, borderStyle: "solid", borderColor: token("border"), borderRadius: RADIUS.outer }}>
              <EmptyState
                icon="image"
                title="No photos selected"
                description="Choose a folder to start culling"
                action={<Button testID="open-modal" label="Import folder" variant="primary" onPress={() => modalOpen.set(true)} />}
              />
            </View>
          </Section>
        </View>
      </View>

      <Modal
        testID="modal"
        open={modalOpen()}
        title="Delete 3 photos?"
        description="They move to the trash and can be restored from there."
        onClose={() => modalOpen.set(false)}
        actions={
          <>
            <Button testID="modal-cancel" label="Cancel" variant="secondary" onPress={() => modalOpen.set(false)} />
            <Button
              testID="modal-confirm"
              label="Delete"
              variant="danger"
              onPress={() => {
                modalOpen.set(false);
                lastAction.set("deleted");
              }}
            />
          </>
        }
      >
        <ToggleRow testID="modal-remember" label="Delete original RAW too" checked={showThumbnails()} onChange={showThumbnails.set} />
      </Modal>
    </View>
  );
}
