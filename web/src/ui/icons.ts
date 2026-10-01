// The ONE place `lucide-react` may be imported from (docs/plans/ui-mac-native-plan.md D4, the
// macOS-native restyle's icon set: this repo's prior design grammar was "no emoji, no icon
// library, Unicode glyphs only" -- ui-mac-native-plan.md supersedes that line). Every icon a
// component needs is re-exported here under a semantic `Icon*` alias naming what it MEANS in
// this app, not what lucide calls the glyph -- so a future icon swap (a different lucide name,
// or a different library entirely) touches this one file, never a component.
//
// Convention for every call site: `<IconSearch size={ICON_SIZE} strokeWidth={ICON_STROKE} />`.
// lucide's own defaults are 24px / strokeWidth 2 -- too heavy for this app's dense chrome --
// so the two constants below are the app-wide default, applied explicitly by the caller rather
// than baked into a wrapper component (this task adds no component; a later layout task is the
// first real caller, and `npm --prefix web run check`'s `eslint` would flag an unused export
// otherwise).
// PROVENANCE: brief-T2.md's own spec (ui-mac-native-plan.md D4, the icon set) -- "sized 16px by
// default, strokeWidth 1.75" is the task's binding value, not this file's own measurement.
export const ICON_SIZE = 16;
// PROVENANCE: brief-T2.md's own spec (ui-mac-native-plan.md D4) -- see `ICON_SIZE` just above;
// 1.75 sits between lucide's default weight (2) and its "thin" preset (1), chosen in the plan
// for this app's denser chrome, not measured here.
export const ICON_STROKE = 1.75;

export {
  Search as IconSearch,
  SquarePen as IconCompose,
  PanelLeft as IconSidebar,
  PanelRight as IconBench,
  Ellipsis as IconMore,
  Settings as IconSettings,
  Keyboard as IconShortcuts,
  EyeOff as IconHidden,
  Eye as IconShown,
  Plus as IconPlus,
  ChevronDown as IconChevronDown,
  ChevronRight as IconChevronRight,
  ArrowUp as IconSend,
  Square as IconStop,
  Lock as IconLock,
  LockOpen as IconUnlock,
  Bot as IconAgents,
  FileText as IconWork,
  SquareTerminal as IconTerminal,
  Pencil as IconEdit,
  Sparkles as IconSkill,
  Wrench as IconTool,
  Check as IconCheck,
  X as IconClose,
  TriangleAlert as IconWarning,
  LoaderCircle as IconSpinner,
  Folder as IconFolder,
  Image as IconImage,
  Activity as IconTrace,
  Info as IconStatus,
} from "lucide-react";
