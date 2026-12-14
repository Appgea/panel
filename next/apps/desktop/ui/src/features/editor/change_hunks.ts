import { changeGutter as sharedGutter, type ChangeHunkActions } from "@appgea/editor/change_hunks";
import { overviewSources } from "./minimap";

export * from "@appgea/editor/change_hunks";

export function changeGutter(path: string, actions: ChangeHunkActions) {
  return sharedGutter(path, actions, (read) => overviewSources.of(read));
}
