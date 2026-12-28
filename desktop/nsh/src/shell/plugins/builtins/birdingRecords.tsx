// 内置观鸟插件：观鸟记录互通（com.pitta.ext.birding-records）。
import type { Component } from "nsh";
import { exportBirdingHtmlReport } from "../../state";
import type { PittaHostApi } from "../hostApi";
import { SlotBridgeView } from "./SlotBridgeView";

export const PLUGIN_ID = "com.pitta.ext.birding-records";
export const LEGACY_ID = "pitta.bundled.birding-records";

export function activateBirdingRecords(api: PittaHostApi): void {
  const RecordsImportDialog: Component = () => (
    <SlotBridgeView
      pluginId={PLUGIN_ID}
      slotId="records.import.dialog"
      title="导入观鸟记录台账"
      testID="builtin-records-import"
      emptyText="观鸟记录导入暂不可用"
    />
  );

  const RecordsExportDialog: Component = () => (
    <SlotBridgeView
      pluginId={PLUGIN_ID}
      slotId="records.export.dialog"
      title="导出观鸟记录"
      testID="builtin-records-export"
      emptyText="观鸟记录导出暂不可用"
    />
  );

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "records.import.dialog",
    title: "导入观鸟记录台账",
    render: RecordsImportDialog,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: "records.export.dialog",
    title: "导出观鸟记录",
    render: RecordsExportDialog,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "records.import_log",
    label: "导入观鸟记录台账",
    group: "HeaderImportMenu",
    priority: 40,
    run: () => api.openDialog("records.import.dialog", PLUGIN_ID),
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "records.export_ebird",
    label: "导出观鸟记录 (eBird / 记录中心)",
    group: "ImportExportMenu",
    priority: 40,
    run: () => api.openDialog("records.export.dialog", PLUGIN_ID),
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-file-export-birding",
    testID: "menu-file-export-birding",
    menuId: "file",
    label: "导出离线观鸟报告",
    icon: "book",
    anchor: "after:menu-file-export",
    order: 10,
    run: () => {
      const res = exportBirdingHtmlReport({ scope: "confirmed" });
      if (res == null) {
        api.notify("离线观鸟报告导出未就绪", true);
      } else if (res.ok) {
        api.notify("已导出离线观鸟报告 (" + String(res.speciesCount ?? 0) + " 种)");
      } else {
        api.notify(res.error ?? "离线观鸟报告导出失败", true);
      }
    },
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "records.menu_export_log",
    menuId: "birding",
    label: "导出观鸟记录台账",
    icon: "upload",
    anchor: "last",
    separatorBefore: true,
    run: () => api.openDialog("records.export.dialog", PLUGIN_ID),
  });
}
