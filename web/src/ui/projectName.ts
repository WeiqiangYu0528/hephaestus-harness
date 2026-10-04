// The folder name the sidebar's project button shows for a project's path.
//
// It is the header subtitle's rule, not a second one: `menuModel.ts`'s `cwdBasename` already
// decides what a working directory is called ("<folder> · Connected"), and the button names the
// same folder, so the two can never disagree. This module only gives the rule the name the button
// thinks in. The rule: the last non-empty segment of the path, trailing slashes ignored, and `/`
// names itself. v1 is Unix-only, so `/` is the only separator.
import { cwdBasename } from "./menuModel";

/** `/Users/max/code/hephaestus` -> `hephaestus`; `/Users/max/code/` -> `code`; `/` -> `/`. */
export function projectName(path: string): string {
  return cwdBasename(path);
}
