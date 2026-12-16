import { BaseWindow, dialog, type MessageBoxOptions } from "electron";

export function updateDialog(options: MessageBoxOptions) {
  const parent = BaseWindow.getFocusedWindow();
  return parent ? dialog.showMessageBox(parent, options) : dialog.showMessageBox(options);
}
