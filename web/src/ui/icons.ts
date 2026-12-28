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
// PROVENANCE: docs/plans/ui-mac-native-plan.md D4 (the icon set) fixes the library and this
// one-module rule, not a size. 16px is the macOS-native restyle's T2 default for icons sitting
// beside 13px body type -- a chosen value, not a measured one; lucide's own is 24px.
export const ICON_SIZE = 16;
// PROVENANCE: as `ICON_SIZE` just above -- docs/plans/ui-mac-native-plan.md D4 names the
// library, not a weight. 1.75 sits just under lucide's default weight (2), chosen at T2 for this
// app's denser chrome, not measured here.
export const ICON_STROKE = 1.75;

export {
  Search as IconSearch,
  MessageSquare as IconConversation,
  Monitor as IconSystem,
  Sun as IconLight,
  Moon as IconDark,
  Trash2 as IconTrash,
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
  UsersRound as IconTeam,
  ListChecks as IconChecks,
  X as IconClose,
  TriangleAlert as IconWarning,
  CircleQuestionMark as IconQuestion,
  LoaderCircle as IconSpinner,
  Folder as IconFolder,
  Image as IconImage,
  Activity as IconTrace,
  Info as IconStatus,
  GitBranch as IconFork,
} from "lucide-react";
