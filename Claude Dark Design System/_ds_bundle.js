/* @ds-bundle: {"format":4,"namespace":"ClaudeDarkDesignSystem_2f5b4d","components":[{"name":"Button","sourcePath":"components/controls/Button.jsx"},{"name":"ButtonRow","sourcePath":"components/controls/Button.jsx"},{"name":"Pills","sourcePath":"components/controls/Pills.jsx"},{"name":"RangeControl","sourcePath":"components/controls/RangeControl.jsx"},{"name":"StepDots","sourcePath":"components/controls/StepDots.jsx"},{"name":"BarChart","sourcePath":"components/data/BarChart.jsx"},{"name":"CodeBlock","sourcePath":"components/data/CodeBlock.jsx"},{"name":"Tok","sourcePath":"components/data/CodeBlock.jsx"},{"name":"DataTable","sourcePath":"components/data/DataTable.jsx"},{"name":"PullQuote","sourcePath":"components/data/PullQuote.jsx"},{"name":"StatCard","sourcePath":"components/data/StatCard.jsx"},{"name":"StatRow","sourcePath":"components/data/StatCard.jsx"},{"name":"StatGrid","sourcePath":"components/data/StatCard.jsx"},{"name":"Badge","sourcePath":"components/diagram/Badge.jsx"},{"name":"Chip","sourcePath":"components/diagram/Chip.jsx"},{"name":"ChipRow","sourcePath":"components/diagram/Chip.jsx"},{"name":"NodeBox","sourcePath":"components/diagram/NodeBox.jsx"},{"name":"SeqDiagram","sourcePath":"components/diagram/SeqDiagram.jsx"},{"name":"StatusGrid","sourcePath":"components/diagram/StatusGrid.jsx"},{"name":"EventLog","sourcePath":"components/diagram/StatusGrid.jsx"},{"name":"Banner","sourcePath":"components/feedback/Banner.jsx"},{"name":"Callout","sourcePath":"components/feedback/Callout.jsx"},{"name":"ProgressBar","sourcePath":"components/feedback/ProgressBar.jsx"},{"name":"ScoreCard","sourcePath":"components/feedback/ScoreCard.jsx"},{"name":"Toast","sourcePath":"components/feedback/Toast.jsx"},{"name":"Card","sourcePath":"components/layout/Card.jsx"},{"name":"Shell","sourcePath":"components/layout/Card.jsx"},{"name":"Footer","sourcePath":"components/layout/Footer.jsx"},{"name":"Hero","sourcePath":"components/layout/Hero.jsx"},{"name":"Section","sourcePath":"components/layout/Section.jsx"},{"name":"Subhead","sourcePath":"components/layout/Section.jsx"},{"name":"Grid","sourcePath":"components/layout/Section.jsx"},{"name":"Sidebar","sourcePath":"components/layout/Sidebar.jsx"},{"name":"Accordion","sourcePath":"components/learning/Accordion.jsx"},{"name":"FlipCard","sourcePath":"components/learning/FlipCard.jsx"},{"name":"MCQ","sourcePath":"components/learning/MCQ.jsx"},{"name":"PrincipleCard","sourcePath":"components/learning/PrincipleCard.jsx"}],"sourceHashes":{"components/controls/Button.jsx":"e8808662f519","components/controls/Pills.jsx":"68c4d1e500d2","components/controls/RangeControl.jsx":"5683698c1626","components/controls/StepDots.jsx":"0270b656f6e6","components/data/BarChart.jsx":"df4f5cd50252","components/data/CodeBlock.jsx":"fcd9b3023c39","components/data/DataTable.jsx":"efac577fc5a7","components/data/PullQuote.jsx":"0a101e64556b","components/data/StatCard.jsx":"7a0a8ff9c70d","components/diagram/Badge.jsx":"d89463be2d21","components/diagram/Chip.jsx":"f1d6baf57c1b","components/diagram/NodeBox.jsx":"59a465fe1645","components/diagram/SeqDiagram.jsx":"d583769b6d96","components/diagram/StatusGrid.jsx":"e638cdb2d1de","components/feedback/Banner.jsx":"719808dbbf6b","components/feedback/Callout.jsx":"876530d84ee4","components/feedback/ProgressBar.jsx":"b555b3eddf8a","components/feedback/ScoreCard.jsx":"ea7abc0d6259","components/feedback/Toast.jsx":"577bf6717dbd","components/layout/Card.jsx":"00fa5b23d5c5","components/layout/Footer.jsx":"ceeaf3579747","components/layout/Hero.jsx":"4cc8eb385b6a","components/layout/Section.jsx":"7cd902e4ce8a","components/layout/Sidebar.jsx":"6e45186b3191","components/learning/Accordion.jsx":"8102f33d87f8","components/learning/FlipCard.jsx":"854d5eb72c36","components/learning/MCQ.jsx":"00428bab12f4","components/learning/PrincipleCard.jsx":"7f9859db1886","ui_kits/interactive-notes/ChunkCalcSection.jsx":"5d683c7c0d79","ui_kits/interactive-notes/HookSection.jsx":"6491ea978dce","ui_kits/interactive-notes/NoteApp.jsx":"b55331b95ec9","ui_kits/interactive-notes/ReadPathSection.jsx":"3db7baea4eaa","ui_kits/interactive-notes/ReviewSection.jsx":"f730ad1ada75"},"inlinedExternals":[],"unexposedExports":[]} */

(() => {

const __ds_ns = (window.ClaudeDarkDesignSystem_2f5b4d = window.ClaudeDarkDesignSystem_2f5b4d || {});

const __ds_scope = {};

(__ds_ns.__errors = __ds_ns.__errors || []);

// components/controls/Button.jsx
try { (() => {
function Button({
  variant = 'solid',
  active = false,
  disabled = false,
  onClick,
  style,
  children
}) {
  const base = {
    fontFamily: 'var(--font-ui)',
    fontSize: 'var(--fs-xs)',
    fontWeight: 600,
    cursor: disabled ? 'not-allowed' : 'pointer',
    borderRadius: 'var(--radius-sm)',
    padding: '9px 15px',
    transition: 'background var(--dur-fast) var(--ease), border-color var(--dur-fast) var(--ease)',
    opacity: disabled ? .4 : 1
  };
  const skin = variant === 'ghost' ? {
    background: active ? 'var(--surface-well)' : 'transparent',
    border: `1px solid ${active ? 'var(--accent)' : 'var(--border-subtle)'}`,
    color: active ? 'var(--text-accent)' : 'var(--text-body)'
  } : {
    background: 'var(--accent)',
    border: '1px solid var(--accent)',
    color: 'var(--text-on-accent)'
  };
  return /*#__PURE__*/React.createElement("button", {
    type: "button",
    disabled: disabled,
    onClick: onClick,
    style: {
      ...base,
      ...skin,
      ...style
    }
  }, children);
}
function ButtonRow({
  children
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'flex',
      flexWrap: 'wrap',
      gap: 'var(--sp-2)',
      margin: 'var(--sp-4) 0'
    }
  }, children);
}
Object.assign(__ds_scope, { Button, ButtonRow });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/controls/Button.jsx", error: String((e && e.message) || e) }); }

// components/controls/Pills.jsx
try { (() => {
function Pills({
  items = [],
  current,
  seen = [],
  onSelect
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'flex',
      flexWrap: 'wrap',
      gap: 8,
      marginBottom: 16
    }
  }, items.map(it => {
    const id = typeof it === 'string' ? it : it.id;
    const label = typeof it === 'string' ? it : it.label;
    const isCur = id === current,
      isSeen = seen.includes(id);
    return /*#__PURE__*/React.createElement("button", {
      key: id,
      type: "button",
      onClick: onSelect && (() => onSelect(id)),
      style: {
        padding: '7px 14px',
        borderRadius: 'var(--radius-pill)',
        border: `1px solid ${isCur || isSeen ? 'var(--accent)' : 'var(--border-subtle)'}`,
        background: isCur ? 'var(--accent)' : 'var(--surface-card)',
        color: isCur ? 'var(--text-on-accent)' : isSeen ? 'var(--text-accent)' : 'var(--text-muted)',
        font: '600 12.5px var(--font-label)',
        cursor: 'pointer'
      }
    }, label);
  }));
}
Object.assign(__ds_scope, { Pills });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/controls/Pills.jsx", error: String((e && e.message) || e) }); }

// components/controls/RangeControl.jsx
try { (() => {
function RangeControl({
  min = 0,
  max = 100,
  step = 1,
  value,
  ticks = [],
  onChange,
  label
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      margin: '20px 0 8px'
    }
  }, label && /*#__PURE__*/React.createElement("span", {
    style: {
      display: 'block',
      font: '500 var(--fs-micro)/var(--lh-ui) var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: '.07em',
      color: 'var(--text-muted)',
      marginBottom: 6
    }
  }, label), /*#__PURE__*/React.createElement("input", {
    type: "range",
    min: min,
    max: max,
    step: step,
    value: value,
    onChange: onChange && (e => onChange(Number(e.target.value))),
    style: {
      width: '100%',
      accentColor: 'var(--accent)',
      height: 22
    }
  }), ticks.length > 0 && /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'flex',
      justifyContent: 'space-between',
      font: '500 10.5px var(--font-label)',
      color: 'var(--text-muted)',
      marginTop: 2
    }
  }, ticks.map((t, i) => /*#__PURE__*/React.createElement("span", {
    key: i
  }, t))));
}
Object.assign(__ds_scope, { RangeControl });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/controls/RangeControl.jsx", error: String((e && e.message) || e) }); }

// components/controls/StepDots.jsx
try { (() => {
function StepDots({
  count,
  current = -1,
  seen = [],
  onSelect
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'flex',
      flexWrap: 'wrap',
      gap: 8,
      marginBottom: 'var(--sp-4)'
    }
  }, Array.from({
    length: count
  }, (_, i) => {
    const isCur = i === current,
      isSeen = seen.includes(i);
    return /*#__PURE__*/React.createElement("button", {
      key: i,
      type: "button",
      onClick: onSelect && (() => onSelect(i)),
      style: {
        width: 30,
        height: 30,
        borderRadius: '50%',
        background: isCur ? 'var(--accent)' : 'var(--surface-card)',
        border: `1px solid ${isCur || isSeen ? 'var(--accent)' : 'var(--border-subtle)'}`,
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        font: '600 12.5px var(--font-ui)',
        cursor: 'pointer',
        color: isCur ? 'var(--text-on-accent)' : isSeen ? 'var(--text-accent)' : 'var(--text-muted)',
        transition: 'all var(--dur-fast) var(--ease)'
      }
    }, i + 1);
  }));
}
Object.assign(__ds_scope, { StepDots });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/controls/StepDots.jsx", error: String((e && e.message) || e) }); }

// components/data/BarChart.jsx
try { (() => {
function BarChart({
  rows = [],
  labelWidth = 170,
  max
}) {
  const peak = max ?? Math.max(...rows.map(r => r.value), 1);
  return /*#__PURE__*/React.createElement("div", {
    style: {
      marginTop: 14,
      display: 'flex',
      flexDirection: 'column',
      gap: 10
    }
  }, rows.map((r, i) => /*#__PURE__*/React.createElement("div", {
    key: i,
    style: {
      display: 'flex',
      alignItems: 'center',
      gap: 10,
      font: '400 var(--fs-xs) var(--font-ui)',
      color: 'var(--text-muted)'
    }
  }, /*#__PURE__*/React.createElement("span", {
    style: {
      width: labelWidth,
      flexShrink: 0
    }
  }, r.label), /*#__PURE__*/React.createElement("span", {
    style: {
      flex: 1,
      height: 14,
      background: 'var(--surface-well)',
      borderRadius: 7,
      overflow: 'hidden',
      border: '1px solid var(--border-subtle)'
    }
  }, /*#__PURE__*/React.createElement("span", {
    style: {
      display: 'block',
      height: '100%',
      width: `${r.value / peak * 100}%`,
      background: r.tone === 'bad' ? 'var(--state-bad)' : r.tone === 'good' ? 'var(--state-good)' : 'var(--accent)',
      borderRadius: 7,
      transition: 'width var(--dur-move) var(--ease)'
    }
  })), /*#__PURE__*/React.createElement("span", {
    style: {
      width: 90,
      textAlign: 'right',
      font: '600 12px var(--font-label)',
      color: 'var(--text-strong)'
    }
  }, r.display ?? r.value))));
}
Object.assign(__ds_scope, { BarChart });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/data/BarChart.jsx", error: String((e && e.message) || e) }); }

// components/data/CodeBlock.jsx
try { (() => {
function CodeBlock({
  label,
  children
}) {
  return /*#__PURE__*/React.createElement("div", null, label && /*#__PURE__*/React.createElement("span", {
    style: {
      display: 'block',
      font: '500 var(--fs-micro)/var(--lh-ui) var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: 'var(--tracking-eyebrow)',
      color: 'var(--text-muted)',
      background: 'var(--surface-card)',
      border: '1px solid var(--border-subtle)',
      borderBottom: 'none',
      borderRadius: 'var(--radius) var(--radius) 0 0',
      padding: 'var(--sp-2) var(--sp-4)'
    }
  }, label), /*#__PURE__*/React.createElement("pre", {
    style: {
      background: 'var(--surface-well)',
      border: '1px solid var(--border-subtle)',
      borderRadius: label ? '0 0 var(--radius) var(--radius)' : 'var(--radius)',
      marginTop: label ? -1 : 0,
      padding: 'var(--sp-4)',
      overflowX: 'auto',
      font: '13px/1.65 var(--font-label)',
      marginBottom: 'var(--sp-5)'
    }
  }, children));
}
function Tok({
  kind,
  children
}) {
  const map = {
    kw: 'var(--code-kw)',
    fn: 'var(--code-fn)',
    str: 'var(--code-str)',
    cmt: 'var(--code-cmt)',
    num: 'var(--code-num)'
  };
  return /*#__PURE__*/React.createElement("span", {
    style: {
      color: map[kind],
      fontStyle: kind === 'cmt' ? 'italic' : 'normal'
    }
  }, children);
}
Object.assign(__ds_scope, { CodeBlock, Tok });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/data/CodeBlock.jsx", error: String((e && e.message) || e) }); }

// components/data/DataTable.jsx
try { (() => {
function DataTable({
  columns = [],
  rows = [],
  rowHeaders = false
}) {
  return /*#__PURE__*/React.createElement("table", {
    style: {
      width: '100%',
      borderCollapse: 'collapse',
      fontSize: 'var(--fs-xs)',
      margin: '18px 0'
    }
  }, /*#__PURE__*/React.createElement("thead", null, /*#__PURE__*/React.createElement("tr", null, columns.map((c, i) => /*#__PURE__*/React.createElement("th", {
    key: i,
    style: {
      border: '1px solid var(--border-subtle)',
      padding: 12,
      background: 'var(--surface-well)',
      font: '600 12px var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: '.03em',
      color: 'var(--text-muted)',
      textAlign: i === 0 && rowHeaders ? 'left' : 'center'
    }
  }, c)))), /*#__PURE__*/React.createElement("tbody", null, rows.map((r, ri) => /*#__PURE__*/React.createElement("tr", {
    key: ri
  }, r.map((cell, ci) => ci === 0 && rowHeaders ? /*#__PURE__*/React.createElement("th", {
    key: ci,
    style: {
      border: '1px solid var(--border-subtle)',
      padding: 12,
      background: 'var(--surface-well)',
      font: '600 12.5px var(--font-ui)',
      color: 'var(--text-strong)',
      textAlign: 'left',
      whiteSpace: 'nowrap'
    }
  }, cell) : /*#__PURE__*/React.createElement("td", {
    key: ci,
    style: {
      border: '1px solid var(--border-subtle)',
      padding: 12,
      textAlign: 'center',
      verticalAlign: 'middle',
      font: '600 13px var(--font-ui)',
      color: 'var(--text-muted)',
      background: 'var(--surface-card)'
    }
  }, cell))))));
}
Object.assign(__ds_scope, { DataTable });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/data/DataTable.jsx", error: String((e && e.message) || e) }); }

// components/data/PullQuote.jsx
try { (() => {
function PullQuote({
  children,
  cite
}) {
  return /*#__PURE__*/React.createElement("figure", {
    style: {
      borderLeft: '2px solid var(--border-strong)',
      paddingLeft: 'var(--sp-4)',
      margin: 'var(--sp-6) 0'
    }
  }, /*#__PURE__*/React.createElement("blockquote", {
    style: {
      margin: 0,
      font: '400 var(--fs-lg)/var(--lh-body) var(--font-display)',
      color: 'var(--text-body)'
    }
  }, children), cite && /*#__PURE__*/React.createElement("figcaption", {
    style: {
      marginTop: 'var(--sp-2)',
      font: '400 var(--fs-xs)/var(--lh-ui) var(--font-ui)',
      color: 'var(--text-muted)'
    }
  }, cite));
}
Object.assign(__ds_scope, { PullQuote });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/data/PullQuote.jsx", error: String((e && e.message) || e) }); }

// components/data/StatCard.jsx
try { (() => {
function StatCard({
  label,
  value,
  tone = 'default',
  size = 'lg'
}) {
  const color = tone === 'good' ? 'var(--state-good)' : tone === 'bad' ? 'var(--state-bad)' : 'var(--text-strong)';
  return /*#__PURE__*/React.createElement("div", {
    style: {
      flex: 1,
      minWidth: size === 'lg' ? 150 : 120,
      border: '1px solid var(--border-subtle)',
      borderRadius: 'var(--radius)',
      padding: size === 'lg' ? '14px 16px' : '12px 14px',
      background: 'var(--surface-card)'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      font: '500 10.5px var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: '.04em',
      color: 'var(--text-muted)',
      marginBottom: size === 'lg' ? 6 : 4
    }
  }, label), /*#__PURE__*/React.createElement("div", {
    style: {
      font: `700 ${size === 'lg' ? '24px/1.1' : '19px'} var(--font-display)`,
      color
    }
  }, value));
}
function StatRow({
  children
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'flex',
      flexWrap: 'wrap',
      gap: 14,
      margin: '18px 0'
    }
  }, children);
}
function StatGrid({
  cols = 3,
  children
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'grid',
      gridTemplateColumns: `repeat(${cols}, minmax(0,1fr))`,
      gap: 10,
      marginTop: 14
    }
  }, children);
}
Object.assign(__ds_scope, { StatCard, StatRow, StatGrid });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/data/StatCard.jsx", error: String((e && e.message) || e) }); }

// components/diagram/Badge.jsx
try { (() => {
function Badge({
  children,
  tone = 'accent',
  outline = false
}) {
  const c = tone === 'bad' ? 'var(--state-bad)' : tone === 'good' ? 'var(--state-good)' : 'var(--accent)';
  return /*#__PURE__*/React.createElement("span", {
    style: {
      display: 'inline-block',
      font: '700 9.5px/1 var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: '.03em',
      padding: '3px 7px',
      borderRadius: 'var(--radius-xs)',
      background: outline ? 'transparent' : c,
      border: outline ? `1px solid var(--border-strong)` : 'none',
      color: outline ? c : 'var(--text-on-accent)'
    }
  }, children);
}
Object.assign(__ds_scope, { Badge });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/diagram/Badge.jsx", error: String((e && e.message) || e) }); }

// components/diagram/Chip.jsx
try { (() => {
function Chip({
  children,
  tone = 'default',
  mono = true,
  sub
}) {
  const c = {
    default: 'var(--border-strong)',
    accent: 'var(--accent)',
    info: 'var(--code-fn)',
    good: 'var(--state-good)',
    bad: 'var(--state-bad)'
  }[tone];
  const fg = tone === 'default' ? 'var(--text-body)' : c;
  return /*#__PURE__*/React.createElement("span", {
    style: {
      display: 'inline-flex',
      flexDirection: sub ? 'column' : 'row',
      alignItems: 'center',
      gap: sub ? 2 : 6,
      font: `600 12px ${mono ? 'var(--font-label)' : 'var(--font-ui)'}`,
      padding: sub ? '6px 12px' : '6px 12px',
      borderRadius: 'var(--radius-pill)',
      border: `1px solid ${c}`,
      color: fg,
      background: 'var(--surface-card)'
    }
  }, children, sub && /*#__PURE__*/React.createElement("span", {
    style: {
      font: '400 10.5px var(--font-label)',
      color: 'var(--text-muted)'
    }
  }, sub));
}
function ChipRow({
  children
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'flex',
      flexWrap: 'wrap',
      gap: 10,
      marginBottom: 14
    }
  }, children);
}
Object.assign(__ds_scope, { Chip, ChipRow });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/diagram/Chip.jsx", error: String((e && e.message) || e) }); }

// components/diagram/NodeBox.jsx
try { (() => {
function NodeBox({
  label,
  sub,
  state = 'idle',
  strong = false,
  style
}) {
  const s = {
    idle: {
      border: 'var(--border-subtle)',
      bg: 'var(--surface-card)',
      fg: 'var(--text-muted)'
    },
    hot: {
      border: 'var(--accent)',
      bg: 'var(--tint-accent)',
      fg: 'var(--text-strong)'
    },
    broken: {
      border: 'var(--state-bad)',
      bg: 'var(--tint-bad)',
      fg: 'var(--state-bad)'
    },
    good: {
      border: 'var(--state-good)',
      bg: 'var(--tint-good)',
      fg: 'var(--state-good)'
    }
  }[state];
  return /*#__PURE__*/React.createElement("div", {
    style: {
      border: `${strong ? 'var(--border-width-strong)' : '1px'} solid ${s.border}`,
      borderRadius: 'var(--radius)',
      background: s.bg,
      padding: '11px 10px',
      font: '600 12.5px var(--font-ui)',
      color: s.fg,
      textAlign: 'center',
      transition: 'all var(--dur-base) var(--ease)',
      ...style
    }
  }, label, sub && /*#__PURE__*/React.createElement("span", {
    style: {
      display: 'block',
      font: '400 11px var(--font-label)',
      color: 'var(--text-muted)',
      marginTop: 4
    }
  }, sub));
}
Object.assign(__ds_scope, { NodeBox });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/diagram/NodeBox.jsx", error: String((e && e.message) || e) }); }

// components/diagram/SeqDiagram.jsx
try { (() => {
function SeqDiagram({
  columns = [],
  packets = [],
  laneWidth = 68
}) {
  const cols = [];
  columns.forEach((col, i) => {
    if (i > 0) {
      const p = packets[i - 1] || {};
      cols.push(/*#__PURE__*/React.createElement("div", {
        key: `net${i}`,
        style: {
          position: 'relative',
          borderLeft: '1px dashed var(--border-strong)',
          borderRight: '1px dashed var(--border-strong)',
          minHeight: 150
        }
      }, /*#__PURE__*/React.createElement("span", {
        style: {
          position: 'absolute',
          top: '50%',
          left: `${p.pos ?? 50}%`,
          width: 11,
          height: 11,
          borderRadius: '50%',
          background: p.lost ? 'var(--state-bad)' : 'var(--accent)',
          opacity: p.show ? 1 : 0,
          transform: 'translate(-50%,-50%)',
          transition: 'left var(--dur-move) var(--ease-linear), opacity var(--dur-slow) var(--ease)'
        }
      })));
    }
    cols.push(/*#__PURE__*/React.createElement("div", {
      key: `col${i}`,
      style: {
        display: 'flex',
        flexDirection: 'column',
        gap: 10,
        justifyContent: 'center'
      }
    }, col));
  });
  const template = columns.map((_, i) => i === 0 ? '1fr' : `${laneWidth}px 1fr`).join(' ');
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'grid',
      gridTemplateColumns: template,
      gap: 10,
      margin: '16px 0'
    }
  }, cols);
}
Object.assign(__ds_scope, { SeqDiagram });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/diagram/SeqDiagram.jsx", error: String((e && e.message) || e) }); }

// components/diagram/StatusGrid.jsx
try { (() => {
function StatusGrid({
  count = 160,
  cols = 16,
  failed = [],
  gap = 5
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'grid',
      gridTemplateColumns: `repeat(${cols}, 1fr)`,
      gap,
      margin: '18px 0 6px'
    }
  }, Array.from({
    length: count
  }, (_, i) => {
    const bad = failed.includes(i);
    return /*#__PURE__*/React.createElement("span", {
      key: i,
      style: {
        aspectRatio: '1',
        borderRadius: 3,
        background: bad ? 'var(--state-bad)' : 'var(--surface-well)',
        border: `1px solid ${bad ? 'var(--state-bad)' : 'var(--border-subtle)'}`,
        transition: 'all .25s var(--ease)'
      }
    });
  }));
}
function EventLog({
  lines = [],
  maxHeight = 130
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      marginTop: 10,
      maxHeight,
      overflowY: 'auto',
      font: '12px/1.6 var(--font-label)',
      color: 'var(--text-muted)',
      background: 'var(--surface-well)',
      border: '1px solid var(--border-subtle)',
      borderRadius: 'var(--radius-sm)',
      padding: '10px 12px'
    }
  }, lines.map((l, i) => /*#__PURE__*/React.createElement("div", {
    key: i,
    style: {
      padding: '1px 0'
    }
  }, l)));
}
Object.assign(__ds_scope, { StatusGrid, EventLog });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/diagram/StatusGrid.jsx", error: String((e && e.message) || e) }); }

// components/feedback/Banner.jsx
try { (() => {
function Banner({
  tone = 'bad',
  show = true,
  children
}) {
  if (!show) return null;
  const c = tone === 'good' ? 'var(--state-good)' : 'var(--state-bad)';
  const fill = tone === 'good' ? 'var(--tint-good)' : 'var(--tint-bad)';
  return /*#__PURE__*/React.createElement("div", {
    style: {
      marginTop: 14,
      padding: '11px 14px',
      borderRadius: 'var(--radius)',
      background: fill,
      border: `1px solid ${c}`,
      color: c,
      font: '600 var(--fs-xs) var(--font-ui)'
    }
  }, children);
}
Object.assign(__ds_scope, { Banner });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/feedback/Banner.jsx", error: String((e && e.message) || e) }); }

// components/feedback/Callout.jsx
try { (() => {
function Callout({
  tone = 'accent',
  style,
  children
}) {
  const edge = tone === 'good' ? 'var(--state-good)' : tone === 'bad' ? 'var(--state-bad)' : 'var(--accent)';
  return /*#__PURE__*/React.createElement("div", {
    style: {
      background: 'var(--surface-well)',
      border: '1px solid var(--border-subtle)',
      borderLeft: `var(--border-accent) solid ${edge}`,
      borderRadius: '0 var(--radius) var(--radius) 0',
      padding: '14px 18px',
      margin: '16px 0',
      font: '400 var(--fs-sm)/1.6 var(--font-ui)',
      color: 'var(--text-body)',
      ...style
    }
  }, children);
}
Object.assign(__ds_scope, { Callout });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/feedback/Callout.jsx", error: String((e && e.message) || e) }); }

// components/feedback/ProgressBar.jsx
try { (() => {
function ProgressBar({
  value = 0,
  tone = 'accent',
  height = 10,
  duration = 'var(--dur-move)',
  label,
  segments
}) {
  const color = tone === 'good' ? 'var(--state-good)' : tone === 'bad' ? 'var(--state-bad)' : 'var(--accent)';
  return /*#__PURE__*/React.createElement("div", null, /*#__PURE__*/React.createElement("div", {
    style: {
      height,
      background: 'var(--surface-well)',
      border: '1px solid var(--border-subtle)',
      borderRadius: height / 2,
      overflow: 'hidden',
      margin: '6px 0 2px',
      display: 'flex'
    }
  }, segments ? segments.map((s, i) => /*#__PURE__*/React.createElement("div", {
    key: i,
    style: {
      height: '100%',
      width: `${s.value}%`,
      background: s.tone === 'good' ? 'var(--state-good)' : s.tone === 'bad' ? 'var(--state-bad)' : 'var(--accent)',
      transition: `width ${duration} var(--ease)`
    }
  })) : /*#__PURE__*/React.createElement("div", {
    style: {
      height: '100%',
      width: `${value}%`,
      background: color,
      borderRadius: height / 2,
      transition: `width ${duration} var(--ease)`
    }
  })), label && /*#__PURE__*/React.createElement("div", {
    style: {
      font: '500 10.5px var(--font-label)',
      color: 'var(--text-muted)'
    }
  }, label));
}
Object.assign(__ds_scope, { ProgressBar });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/feedback/ProgressBar.jsx", error: String((e && e.message) || e) }); }

// components/feedback/ScoreCard.jsx
try { (() => {
function ScoreCard({
  score,
  total,
  message,
  show = true
}) {
  if (!show) return null;
  return /*#__PURE__*/React.createElement("div", {
    style: {
      marginTop: 'var(--sp-4)',
      padding: 17,
      borderRadius: 'var(--radius)',
      background: 'var(--surface-well)',
      border: '1px solid var(--border-subtle)'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      font: '600 26px/1 var(--font-display)',
      color: 'var(--text-strong)'
    }
  }, score, " / ", total), message && /*#__PURE__*/React.createElement("div", {
    style: {
      marginTop: 6,
      color: 'var(--text-muted)',
      fontSize: 'var(--fs-xs)'
    }
  }, message));
}
Object.assign(__ds_scope, { ScoreCard });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/feedback/ScoreCard.jsx", error: String((e && e.message) || e) }); }

// components/feedback/Toast.jsx
try { (() => {
function Toast({
  show = false,
  children
}) {
  if (!show) return null;
  return /*#__PURE__*/React.createElement("div", {
    style: {
      position: 'fixed',
      bottom: 24,
      left: '50%',
      transform: 'translateX(-50%)',
      background: 'var(--surface-card)',
      border: '1px solid var(--accent)',
      color: 'var(--text-strong)',
      padding: '11px 18px',
      borderRadius: 'var(--radius)',
      font: '600 var(--fs-xs) var(--font-ui)',
      boxShadow: 'var(--shadow-float)',
      zIndex: 100
    }
  }, children);
}
Object.assign(__ds_scope, { Toast });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/feedback/Toast.jsx", error: String((e && e.message) || e) }); }

// components/layout/Card.jsx
try { (() => {
function Card({
  well = false,
  dashed = false,
  pad = 'var(--sp-5)',
  style,
  children
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      background: well ? 'var(--surface-well)' : 'var(--surface-card)',
      border: `1px ${dashed ? 'dashed' : 'solid'} ${dashed ? 'var(--border-strong)' : 'var(--border-subtle)'}`,
      borderRadius: 'var(--radius)',
      padding: pad,
      ...style
    }
  }, children);
}
function Shell({
  children,
  style
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      width: '100%',
      maxWidth: 'var(--shell)',
      marginInline: 'auto',
      paddingInline: 'var(--gutter)',
      ...style
    }
  }, children);
}
Object.assign(__ds_scope, { Card, Shell });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/layout/Card.jsx", error: String((e && e.message) || e) }); }

// components/layout/Footer.jsx
try { (() => {
function Footer({
  children
}) {
  return /*#__PURE__*/React.createElement("footer", {
    style: {
      borderTop: '1px solid var(--border-subtle)',
      marginTop: 'var(--sp-6)',
      padding: 'var(--sp-6) 0 var(--sp-9)'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      width: '100%',
      maxWidth: 'var(--shell)',
      marginInline: 'auto',
      paddingInline: 'var(--gutter)'
    }
  }, /*#__PURE__*/React.createElement("p", {
    style: {
      font: '400 var(--fs-xs)/var(--lh-ui) var(--font-ui)',
      color: 'var(--text-muted)',
      margin: 0
    }
  }, children)));
}
Object.assign(__ds_scope, { Footer });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/layout/Footer.jsx", error: String((e && e.message) || e) }); }

// components/layout/Hero.jsx
try { (() => {
function Hero({
  kicker,
  title,
  sub,
  subs,
  children,
  sources
}) {
  const paras = subs ?? (sub ? [sub] : []);
  return /*#__PURE__*/React.createElement("header", {
    style: {
      padding: 'var(--sp-8) 0 var(--sp-7)'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      width: '100%',
      maxWidth: 'var(--shell)',
      marginInline: 'auto',
      paddingInline: 'var(--gutter)'
    }
  }, kicker && /*#__PURE__*/React.createElement("p", {
    style: {
      display: 'block',
      font: '600 var(--fs-micro)/var(--lh-ui) var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: '.1em',
      color: 'var(--text-accent)',
      margin: '0 0 var(--sp-3)'
    }
  }, kicker), /*#__PURE__*/React.createElement("h1", {
    style: {
      font: '600 var(--fs-h1)/var(--lh-tight) var(--font-display)',
      letterSpacing: 'var(--tracking-display)',
      color: 'var(--text-strong)',
      margin: '0 0 var(--sp-4)',
      maxWidth: '26ch'
    }
  }, title), paras.map((p, i) => /*#__PURE__*/React.createElement("p", {
    key: i,
    style: {
      color: 'var(--text-muted)',
      font: '400 var(--fs-lg)/var(--lh-body) var(--font-ui)',
      maxWidth: 'var(--measure-prose)',
      margin: '0 0 var(--sp-5)'
    }
  }, p)), children, sources && /*#__PURE__*/React.createElement("p", {
    style: {
      font: '400 var(--fs-xs)/var(--lh-ui) var(--font-ui)',
      color: 'var(--text-muted)',
      paddingTop: 'var(--sp-5)',
      borderTop: '1px solid var(--border-subtle)'
    }
  }, sources)));
}
Object.assign(__ds_scope, { Hero });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/layout/Hero.jsx", error: String((e && e.message) || e) }); }

// components/layout/Section.jsx
try { (() => {
function Section({
  id,
  eyebrow,
  title,
  lede,
  first = false,
  children
}) {
  return /*#__PURE__*/React.createElement("section", {
    id: id,
    style: {
      padding: 'var(--sp-8) 0',
      borderTop: first ? 'none' : '1px solid var(--border-subtle)',
      scrollMarginTop: 96
    }
  }, eyebrow && /*#__PURE__*/React.createElement("span", {
    style: {
      display: 'block',
      font: '600 var(--fs-micro)/var(--lh-ui) var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: 'var(--tracking-eyebrow)',
      color: 'var(--text-accent)',
      marginBottom: 'var(--sp-2)'
    }
  }, eyebrow), title && /*#__PURE__*/React.createElement("h2", {
    style: {
      font: '600 var(--fs-h2)/var(--lh-head) var(--font-display)',
      letterSpacing: 'var(--tracking-head)',
      color: 'var(--text-strong)',
      margin: '0 0 var(--sp-3)'
    }
  }, title), lede && /*#__PURE__*/React.createElement("p", {
    style: {
      color: 'var(--text-muted)',
      font: '400 var(--fs-base)/var(--lh-body) var(--font-ui)',
      maxWidth: 'var(--measure-prose)',
      margin: '0 0 var(--sp-6)'
    }
  }, lede), children);
}
function Subhead({
  children
}) {
  return /*#__PURE__*/React.createElement("h3", {
    style: {
      font: '600 var(--fs-h3)/var(--lh-head) var(--font-display)',
      color: 'var(--text-strong)',
      margin: 'var(--sp-6) 0 var(--sp-2)'
    }
  }, children);
}
function Grid({
  cols = 2,
  children
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'grid',
      gridTemplateColumns: `repeat(${cols}, minmax(0,1fr))`,
      gap: cols > 2 ? 'var(--sp-3)' : 'var(--sp-4)'
    }
  }, children);
}
Object.assign(__ds_scope, { Section, Subhead, Grid });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/layout/Section.jsx", error: String((e && e.message) || e) }); }

// components/layout/Sidebar.jsx
try { (() => {
function Sidebar({
  brand,
  items = [],
  current,
  done = [],
  progressLabel,
  showProgress = true,
  onNavigate
}) {
  const pct = items.length ? Math.round(done.length / items.length * 100) : 0;
  const label = progressLabel ?? `${done.length} / ${items.length} mastered`;
  return /*#__PURE__*/React.createElement("aside", {
    style: {
      position: 'fixed',
      top: 0,
      left: 0,
      bottom: 0,
      width: 'var(--sidebar-w)',
      zIndex: 50,
      display: 'flex',
      flexDirection: 'column',
      padding: '26px 20px',
      background: 'var(--surface-page)',
      borderRight: '1px solid var(--border-subtle)',
      overflowY: 'auto'
    }
  }, /*#__PURE__*/React.createElement("span", {
    style: {
      font: '600 17px/1.3 var(--font-display)',
      color: 'var(--text-strong)',
      whiteSpace: 'pre-line'
    }
  }, brand), /*#__PURE__*/React.createElement("nav", {
    style: {
      display: 'flex',
      flexDirection: 'column',
      gap: 1,
      marginTop: 30
    }
  }, items.map(it => {
    const isDone = done.includes(it.id);
    const isCur = current === it.id;
    return /*#__PURE__*/React.createElement("a", {
      key: it.id,
      href: `#${it.id}`,
      onClick: onNavigate && (e => onNavigate(it.id, e)),
      style: {
        font: '400 var(--fs-xs)/1.4 var(--font-ui)',
        color: isDone || isCur ? 'var(--text-accent)' : 'var(--text-muted)',
        textDecoration: 'none',
        padding: '8px 10px',
        borderRadius: 6,
        borderLeft: `2px solid ${isDone || isCur ? 'var(--accent)' : 'transparent'}`,
        background: isCur ? 'var(--surface-well)' : 'transparent'
      }
    }, it.label);
  })), /*#__PURE__*/React.createElement("div", {
    style: {
      flex: 1,
      minHeight: 20
    }
  }), showProgress && /*#__PURE__*/React.createElement("div", {
    style: {
      paddingTop: 16,
      borderTop: '1px solid var(--border-subtle)'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      height: 4,
      background: 'var(--border-subtle)',
      borderRadius: 4,
      overflow: 'hidden',
      marginBottom: 8
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      height: '100%',
      width: `${pct}%`,
      background: 'var(--accent)',
      transition: 'width .5s var(--ease)'
    }
  })), /*#__PURE__*/React.createElement("div", {
    style: {
      font: '500 var(--fs-micro)/var(--lh-ui) var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: '.07em',
      color: 'var(--text-muted)',
      whiteSpace: 'nowrap',
      fontVariantNumeric: 'tabular-nums'
    }
  }, label)));
}
Object.assign(__ds_scope, { Sidebar });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/layout/Sidebar.jsx", error: String((e && e.message) || e) }); }

// components/learning/Accordion.jsx
try { (() => {
function Accordion({
  items = [],
  openIds = [],
  onToggle
}) {
  return /*#__PURE__*/React.createElement("div", null, items.map(it => {
    const open = openIds.includes(it.id);
    return /*#__PURE__*/React.createElement("div", {
      key: it.id,
      style: {
        border: '1px solid var(--border-subtle)',
        borderRadius: 'var(--radius)',
        marginBottom: 8,
        overflow: 'hidden',
        background: 'var(--surface-card)'
      }
    }, /*#__PURE__*/React.createElement("button", {
      type: "button",
      onClick: onToggle && (() => onToggle(it.id)),
      style: {
        width: '100%',
        textAlign: 'left',
        background: open ? 'var(--surface-well)' : 'transparent',
        border: 'none',
        padding: '14px 16px',
        font: '600 var(--fs-sm) var(--font-ui)',
        color: 'var(--text-strong)',
        cursor: 'pointer',
        display: 'flex',
        justifyContent: 'space-between',
        alignItems: 'center',
        gap: 10
      }
    }, /*#__PURE__*/React.createElement("span", null, it.title), /*#__PURE__*/React.createElement("span", {
      style: {
        color: 'var(--text-muted)',
        flexShrink: 0,
        transition: 'transform var(--dur-base) var(--ease)',
        transform: open ? 'rotate(180deg)' : 'none'
      }
    }, "\u2304")), /*#__PURE__*/React.createElement("div", {
      style: {
        maxHeight: open ? 600 : 0,
        overflow: 'hidden',
        transition: 'max-height var(--dur-slow) var(--ease)'
      }
    }, /*#__PURE__*/React.createElement("div", {
      style: {
        padding: '0 16px 16px',
        fontSize: 'var(--fs-xs)',
        color: 'var(--text-muted)'
      }
    }, it.body)));
  }));
}
Object.assign(__ds_scope, { Accordion });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/learning/Accordion.jsx", error: String((e && e.message) || e) }); }

// components/learning/FlipCard.jsx
try { (() => {
function FlipCard({
  front,
  back,
  flag,
  flipped = false,
  onFlip,
  height = 190
}) {
  const face = {
    position: 'absolute',
    inset: 0,
    backfaceVisibility: 'hidden',
    borderRadius: 'var(--radius)',
    border: '1px solid var(--border-subtle)',
    padding: '16px 18px',
    display: 'flex',
    alignItems: 'flex-start',
    overflowY: 'auto'
  };
  return /*#__PURE__*/React.createElement("div", {
    onClick: onFlip,
    style: {
      perspective: 1000,
      height,
      cursor: 'pointer'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      position: 'relative',
      width: '100%',
      height: '100%',
      transition: 'transform .5s',
      transformStyle: 'preserve-3d',
      transform: flipped ? 'rotateY(180deg)' : 'none'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      ...face,
      background: 'var(--surface-card)',
      font: '600 var(--fs-sm)/1.45 var(--font-display)',
      color: 'var(--text-strong)'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      width: '100%'
    }
  }, front)), /*#__PURE__*/React.createElement("div", {
    style: {
      ...face,
      background: 'var(--surface-well)',
      transform: 'rotateY(180deg)',
      color: 'var(--text-muted)',
      fontSize: 'var(--fs-xs)'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      width: '100%'
    }
  }, flag && /*#__PURE__*/React.createElement(React.Fragment, null, /*#__PURE__*/React.createElement("span", {
    style: {
      display: 'inline-block',
      font: '600 10.5px/1 var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: 'var(--tracking-label)',
      background: 'transparent',
      border: '1px solid var(--border-strong)',
      color: 'var(--text-accent)',
      padding: '3px 7px',
      borderRadius: 'var(--radius-xs)',
      marginBottom: 7
    }
  }, flag), /*#__PURE__*/React.createElement("br", null)), back))));
}
Object.assign(__ds_scope, { FlipCard });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/learning/FlipCard.jsx", error: String((e && e.message) || e) }); }

// components/learning/MCQ.jsx
try { (() => {
function MCQ({
  question,
  options = [],
  correct,
  chosen = null,
  explanation,
  onChoose
}) {
  const answered = chosen !== null && chosen !== undefined;
  return /*#__PURE__*/React.createElement("div", {
    style: {
      border: '1px solid var(--border-subtle)',
      borderRadius: 'var(--radius)',
      padding: '15px 16px',
      background: 'var(--surface-well)',
      marginTop: 'var(--sp-3)'
    }
  }, /*#__PURE__*/React.createElement("div", {
    style: {
      font: '600 var(--fs-sm)/1.4 var(--font-ui)',
      color: 'var(--text-strong)',
      marginBottom: 11
    }
  }, question), options.map((o, i) => {
    const isRight = i === correct,
      picked = i === chosen;
    const state = !answered ? null : isRight ? 'correct' : picked ? 'wrong' : null;
    return /*#__PURE__*/React.createElement("button", {
      key: i,
      type: "button",
      disabled: answered,
      onClick: onChoose && (() => onChoose(i)),
      style: {
        display: 'block',
        width: '100%',
        textAlign: 'left',
        background: state === 'correct' ? 'var(--tint-good)' : state === 'wrong' ? 'var(--tint-bad)' : 'var(--surface-card)',
        border: `1px solid ${state === 'correct' ? 'var(--state-good)' : state === 'wrong' ? 'var(--state-bad)' : 'var(--border-subtle)'}`,
        borderRadius: 'var(--radius-sm)',
        padding: '9px 12px',
        marginBottom: 7,
        color: 'var(--text-body)',
        cursor: answered ? 'default' : 'pointer',
        fontSize: 'var(--fs-xs)',
        fontFamily: 'var(--font-ui)'
      }
    }, o);
  }), answered && explanation && /*#__PURE__*/React.createElement("div", {
    style: {
      marginTop: 9,
      fontSize: 'var(--fs-xs)',
      color: 'var(--text-muted)'
    }
  }, explanation));
}
Object.assign(__ds_scope, { MCQ });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/learning/MCQ.jsx", error: String((e && e.message) || e) }); }

// components/learning/PrincipleCard.jsx
try { (() => {
function PrincipleCard({
  title,
  children,
  tags = []
}) {
  return /*#__PURE__*/React.createElement("div", {
    style: {
      background: 'var(--surface-card)',
      border: '1px solid var(--border-subtle)',
      borderRadius: 'var(--radius)',
      padding: 17
    }
  }, /*#__PURE__*/React.createElement("h4", {
    style: {
      margin: '0 0 7px',
      font: '600 var(--fs-sm)/1.35 var(--font-display)',
      color: 'var(--text-strong)'
    }
  }, title), /*#__PURE__*/React.createElement("p", {
    style: {
      margin: '0 0 10px',
      color: 'var(--text-muted)',
      fontSize: 'var(--fs-xs)'
    }
  }, children), tags.length > 0 && /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'flex',
      flexWrap: 'wrap',
      gap: 6
    }
  }, tags.map((t, i) => /*#__PURE__*/React.createElement("span", {
    key: i,
    style: {
      font: '500 10.5px/1 var(--font-label)',
      textTransform: 'uppercase',
      letterSpacing: '.03em',
      background: 'var(--surface-well)',
      border: '1px solid var(--border-subtle)',
      padding: '4px 8px',
      borderRadius: 'var(--radius-pill)',
      color: 'var(--text-muted)'
    }
  }, t))));
}
Object.assign(__ds_scope, { PrincipleCard });
})(); } catch (e) { __ds_ns.__errors.push({ path: "components/learning/PrincipleCard.jsx", error: String((e && e.message) || e) }); }

// ui_kits/interactive-notes/ChunkCalcSection.jsx
try { (() => {
const DS_cc = () => window.ClaudeDarkDesignSystem_2f5b4d;
const SIZES = [1, 2, 4, 8, 16, 32, 64, 128, 256];
const CLUSTERS = {
  A: [['Chunkservers', '342'], ['Available disk', '72 TB'], ['Used disk', '55 TB'], ['Number of files', '735 k'], ['Number of chunks', '992 k'], ['Metadata at master', '48 MB']],
  B: [['Chunkservers', '227'], ['Available disk', '180 TB'], ['Used disk', '155 TB'], ['Number of files', '737 k'], ['Number of chunks', '1550 k'], ['Metadata at master', '60 MB']]
};
function ChunkCalcSection({
  onMastered
}) {
  const {
    Section,
    Card,
    Callout,
    RangeControl,
    StatCard,
    StatRow,
    StatGrid,
    Button,
    ButtonRow,
    Subhead,
    BarChart
  } = DS_cc();
  const [i, setI] = React.useState(6);
  const [cluster, setCluster] = React.useState('A');
  const mb = SIZES[i];
  const chunks = Math.round(16 * 1024 * 1024 / mb);
  const metaMB = chunks * 64 / (1024 * 1024);
  const heavy = metaMB > 64;
  const note = mb <= 4 ? 'Far too small: the master’s metadata no longer fits comfortably in RAM, and clients come back to ask about a new chunk constantly.' : mb >= 128 ? 'Large chunks keep metadata tiny, but a small file that lives in one chunk makes its three chunkservers a hotspot.' : 'This is close to what GFS actually chose — small enough to fit comfortably in RAM even at huge scale, big enough that clients rarely have to come back and ask.';
  return /*#__PURE__*/React.createElement(Section, {
    id: "chunks",
    eyebrow: "03 \u2014 Capacity story",
    title: "Why 64 MB chunks?",
    lede: "\u201C64 megabytes sounds awkwardly large!\u201D is a direct quote from the course FAQ. Drag the slider and watch what chunk size does to the one thing that has to fit entirely in the master\u2019s RAM."
  }, /*#__PURE__*/React.createElement(Card, null, /*#__PURE__*/React.createElement(RangeControl, {
    min: 0,
    max: 8,
    value: i,
    onChange: v => {
      setI(v);
      onMastered && onMastered();
    },
    ticks: ['1 MB', '2', '4', '8', '16', '32', '64 MB', '128', '256 MB']
  }), /*#__PURE__*/React.createElement(StatRow, null, /*#__PURE__*/React.createElement(StatCard, {
    label: "Chunk size",
    value: mb + ' MB'
  }), /*#__PURE__*/React.createElement(StatCard, {
    label: "Chunks for 16 TB",
    value: chunks.toLocaleString(),
    tone: chunks > 4000000 ? 'bad' : 'default'
  }), /*#__PURE__*/React.createElement(StatCard, {
    label: "Metadata at the master",
    value: metaMB >= 1024 ? (metaMB / 1024).toFixed(1) + ' GB' : Math.round(metaMB) + ' MB',
    tone: heavy ? 'bad' : 'good'
  })), /*#__PURE__*/React.createElement(Callout, null, note)), /*#__PURE__*/React.createElement(Subhead, null, "What real Google clusters looked like"), /*#__PURE__*/React.createElement(Card, null, /*#__PURE__*/React.createElement(ButtonRow, null, /*#__PURE__*/React.createElement(Button, {
    variant: "ghost",
    active: cluster === 'A',
    onClick: () => setCluster('A')
  }, "Cluster A (R&D)"), /*#__PURE__*/React.createElement(Button, {
    variant: "ghost",
    active: cluster === 'B',
    onClick: () => setCluster('B')
  }, "Cluster B (production)")), /*#__PURE__*/React.createElement(StatGrid, {
    cols: 3
  }, CLUSTERS[cluster].map(([l, v]) => /*#__PURE__*/React.createElement(StatCard, {
    key: l,
    size: "sm",
    label: l,
    value: v
  })))), /*#__PURE__*/React.createElement(Subhead, null, "Where the time goes"), /*#__PURE__*/React.createElement(BarChart, {
    labelWidth: 170,
    rows: [{
      label: 'Read, 1 client',
      value: 10,
      display: '10 MB/s'
    }, {
      label: 'Read, 16 clients',
      value: 94,
      display: '94 MB/s'
    }, {
      label: 'Write, 16 clients',
      value: 35,
      display: '35 MB/s',
      tone: 'bad'
    }, {
      label: 'Record append, 16 clients',
      value: 4.8,
      display: '4.8 MB/s',
      tone: 'bad'
    }]
  }));
}
window.ChunkCalcSection = ChunkCalcSection;
})(); } catch (e) { __ds_ns.__errors.push({ path: "ui_kits/interactive-notes/ChunkCalcSection.jsx", error: String((e && e.message) || e) }); }

// ui_kits/interactive-notes/HookSection.jsx
try { (() => {
const DS_hook = () => window.ClaudeDarkDesignSystem_2f5b4d;
function HookSection({
  onMastered
}) {
  const {
    Section,
    Card,
    Grid,
    Callout,
    Button,
    ButtonRow,
    StatusGrid,
    EventLog,
    PullQuote
  } = DS_hook();
  const [failed, setFailed] = React.useState([]);
  const [log, setLog] = React.useState([]);
  const [running, setRunning] = React.useState(false);
  const REASONS = ['disk sector unreadable', 'stopped answering heartbeats', 'power supply fault', 'memory corruption detected', 'kernel panic on write', 'network link flapping'];
  function run() {
    setRunning(true);
    setFailed([]);
    setLog([]);
    let n = 0;
    const tick = setInterval(() => {
      n++;
      const idx = Math.floor(Math.random() * 160);
      const node = 'cs-' + String(Math.floor(Math.random() * 900) + 100);
      setFailed(f => f.includes(idx) ? f : [...f, idx]);
      setLog(l => [/*#__PURE__*/React.createElement("span", {
        key: n
      }, /*#__PURE__*/React.createElement("b", {
        style: {
          color: 'var(--state-bad)'
        }
      }, node), " ", REASONS[n % REASONS.length]), ...l]);
      if (n >= 14) {
        clearInterval(tick);
        setRunning(false);
        onMastered && onMastered();
      }
    }, 240);
  }
  return /*#__PURE__*/React.createElement(Section, {
    first: true,
    id: "hook",
    eyebrow: "01 \u2014 Why does Google need its own filesystem?",
    title: "Component failure is the norm, not the exception",
    lede: "GFS runs on hundreds to thousands of cheap, ordinary machines \u2014 not because Google couldn\u2019t afford better hardware, but because at that scale, something is always broken. The whole design starts from that one uncomfortable fact."
  }, /*#__PURE__*/React.createElement(Card, null, /*#__PURE__*/React.createElement(ButtonRow, null, /*#__PURE__*/React.createElement(Button, {
    onClick: run,
    disabled: running
  }, "\u25B6 Simulate a day at Google scale (1,000+ machines)")), /*#__PURE__*/React.createElement(StatusGrid, {
    count: 160,
    cols: 16,
    failed: failed
  }), /*#__PURE__*/React.createElement("div", {
    style: {
      display: 'flex',
      alignItems: 'baseline',
      gap: 12,
      marginTop: 14
    }
  }, /*#__PURE__*/React.createElement("span", {
    style: {
      font: '700 34px/1 var(--font-mono)',
      color: 'var(--state-bad)'
    }
  }, failed.length), /*#__PURE__*/React.createElement("span", {
    style: {
      font: '500 var(--fs-xs) var(--font-sans)',
      color: 'var(--text-muted)'
    }
  }, "component failures logged today", /*#__PURE__*/React.createElement("br", null), "\u2014 out of 160 machines shown")), log.length > 0 && /*#__PURE__*/React.createElement(EventLog, {
    lines: log
  })), /*#__PURE__*/React.createElement(Callout, null, /*#__PURE__*/React.createElement("b", null, "From the paper\u2019s own assumptions:"), " component failures are the norm rather than the exception \u2014 the quantity of commodity components virtually guarantees that some are not functional at any given time. Monitoring, error detection, fault tolerance and automatic recovery aren\u2019t nice-to-haves here; they\u2019re the entire point of the system."), /*#__PURE__*/React.createElement(Grid, {
    cols: 2
  }, /*#__PURE__*/React.createElement(Card, null, /*#__PURE__*/React.createElement("p", {
    style: {
      margin: '0 0 8px'
    }
  }, /*#__PURE__*/React.createElement("b", null, "Few, huge files"), " \u2014 millions of files, each often 100 MB or larger, rather than billions of small ones."), /*#__PURE__*/React.createElement("p", {
    style: {
      margin: 0
    }
  }, /*#__PURE__*/React.createElement("b", null, "Appends, not overwrites"), " \u2014 once written, files are mostly only appended to and read, often sequentially.")), /*#__PURE__*/React.createElement(Card, null, /*#__PURE__*/React.createElement("p", {
    style: {
      margin: '0 0 8px'
    }
  }, /*#__PURE__*/React.createElement("b", null, "Throughput over latency"), " \u2014 applications care about processing bulk data at a high sustained rate."), /*#__PURE__*/React.createElement("p", {
    style: {
      margin: 0
    }
  }, /*#__PURE__*/React.createElement("b", null, "Co-designed apps"), " \u2014 GFS isn\u2019t POSIX. Applications are written ", /*#__PURE__*/React.createElement("i", null, "knowing"), " its quirks."))), /*#__PURE__*/React.createElement(PullQuote, {
    cite: "Ghemawat, Gobioff & Leung, The Google File System (SOSP \u201903)"
  }, "Component failures are the norm rather than the exception."));
}
window.HookSection = HookSection;
})(); } catch (e) { __ds_ns.__errors.push({ path: "ui_kits/interactive-notes/HookSection.jsx", error: String((e && e.message) || e) }); }

// ui_kits/interactive-notes/NoteApp.jsx
try { (() => {
const DS_app = () => window.ClaudeDarkDesignSystem_2f5b4d;
const NAV = [{
  id: 'hook',
  label: '01 · Why a new FS?'
}, {
  id: 'architecture',
  label: '02 · Read path'
}, {
  id: 'chunks',
  label: '03 · Chunk size'
}, {
  id: 'failures',
  label: '04 · Leases & crashes'
}, {
  id: 'principles',
  label: '05 · Principles'
}, {
  id: 'selftest',
  label: '06 · Self-test'
}];
function NoteApp() {
  const {
    Sidebar,
    Hero,
    Shell,
    Footer,
    Callout,
    Toast
  } = DS_app();
  const [done, setDone] = React.useState([]);
  const [current, setCurrent] = React.useState('hook');
  const master = id => setDone(d => d.includes(id) ? d : [...d, id]);
  return /*#__PURE__*/React.createElement(React.Fragment, null, /*#__PURE__*/React.createElement(Sidebar, {
    brand: "GFS\nInteractive Notes",
    items: NAV,
    done: done,
    current: current,
    onNavigate: id => setCurrent(id)
  }), /*#__PURE__*/React.createElement("div", {
    style: {
      marginLeft: 'var(--sidebar-w)'
    }
  }, /*#__PURE__*/React.createElement(Hero, {
    kicker: "Interactive companion \xB7 Lecture 3",
    title: "The Google File System, from first principles",
    subs: ['A failure simulator, a read path you click through step by step, and a chunk-size calculator that turns “64 MB sounds awkward” into real master-RAM math. Built to be played with, not read.'],
    sources: /*#__PURE__*/React.createElement(React.Fragment, null, "Sourced from ", /*#__PURE__*/React.createElement("code", {
      className: "inline"
    }, "l-gfs.txt"), ", ", /*#__PURE__*/React.createElement("code", {
      className: "inline"
    }, "gfs-faq.txt"), ", and Ghemawat, Gobioff & Leung, ", /*#__PURE__*/React.createElement("i", null, "The Google File System"), " (SOSP \u201903).")
  }, /*#__PURE__*/React.createElement(Callout, {
    style: {
      maxWidth: '40rem'
    }
  }, /*#__PURE__*/React.createElement("b", null, "How to use this page:"), " read top to bottom \u2014 each section assumes only the ones before it. Nothing auto-plays: \u25B6 runs a simulation, the numbered dots step a walkthrough one beat at a time.")), /*#__PURE__*/React.createElement(Shell, {
    style: {
      display: 'block'
    }
  }, /*#__PURE__*/React.createElement(window.HookSection, {
    onMastered: () => master('hook')
  }), /*#__PURE__*/React.createElement(window.ReadPathSection, {
    onMastered: () => master('architecture')
  }), /*#__PURE__*/React.createElement(window.ChunkCalcSection, {
    onMastered: () => master('chunks')
  }), /*#__PURE__*/React.createElement(window.ReviewSection, {
    onMastered: () => {
      master('failures');
      master('principles');
      master('selftest');
    }
  }), /*#__PURE__*/React.createElement(Footer, null, "Built from ", /*#__PURE__*/React.createElement("code", {
    className: "inline"
  }, "l-gfs.txt"), ", ", /*#__PURE__*/React.createElement("code", {
    className: "inline"
  }, "gfs-faq.txt"), ", and the GFS paper (SOSP \u201903). Part of an interactive companion series alongside the MapReduce and Threads & RPC notes."))), /*#__PURE__*/React.createElement(Toast, {
    show: done.length >= NAV.length
  }, "All sections mastered \u2014 nice work."));
}
window.NoteApp = NoteApp;
})(); } catch (e) { __ds_ns.__errors.push({ path: "ui_kits/interactive-notes/NoteApp.jsx", error: String((e && e.message) || e) }); }

// ui_kits/interactive-notes/ReadPathSection.jsx
try { (() => {
const DS_rp = () => window.ClaudeDarkDesignSystem_2f5b4d;
const READ_STEPS = [{
  detail: 'The application calls read(filename, byte range). The GFS client library translates that byte range into a chunk index — filename plus chunk index is all the master needs.',
  hot: 'client',
  packet: null
}, {
  detail: 'The client asks the master: where is chunk index 3 of /foo/bar? This is a metadata request only — no file data ever crosses this link.',
  hot: 'master',
  packet: {
    lane: 0,
    pos: 0
  }
}, {
  detail: 'The master looks up the chunk handle (2ef0) and the list of chunkservers holding replicas, and replies. The client caches this answer.',
  hot: 'master',
  packet: {
    lane: 0,
    pos: 100
  }
}, {
  detail: 'The client picks the closest replica — network topology matters here — and sends it the chunk handle and byte range.',
  hot: 'client',
  packet: {
    lane: 1,
    pos: 0
  }
}, {
  detail: 'The chunkserver reads the chunk from its local Linux filesystem. A chunk is just an ordinary file on an ordinary disk.',
  hot: 'chunkserver',
  packet: {
    lane: 1,
    pos: 100
  }
}, {
  detail: 'The bytes go straight back to the client. The master never touched them, which is exactly why one master can serve a cluster of hundreds of chunkservers.',
  hot: 'client',
  packet: {
    lane: 1,
    pos: 0
  }
}];
function ReadPathSection({
  onMastered
}) {
  const {
    Section,
    Card,
    Callout,
    StepDots,
    SeqDiagram,
    NodeBox
  } = DS_rp();
  const [step, setStep] = React.useState(-1);
  const [seen, setSeen] = React.useState([]);
  function pick(i) {
    setStep(i);
    setSeen(s => {
      const next = s.includes(i) ? s : [...s, i];
      if (next.length === READ_STEPS.length) onMastered && onMastered();
      return next;
    });
  }
  const cur = READ_STEPS[step];
  const st = name => cur && cur.hot === name ? 'hot' : 'idle';
  const lane = i => cur && cur.packet && cur.packet.lane === i ? {
    show: true,
    pos: cur.packet.pos
  } : {
    show: false
  };
  return /*#__PURE__*/React.createElement(Section, {
    id: "architecture",
    eyebrow: "02 \u2014 Figure 1: GFS architecture",
    title: "What happens when a client reads a file?",
    lede: "One master holds all the metadata. Hundreds of chunkservers hold the actual bytes, each chunk replicated on three of them. Click through the six steps of a simple read."
  }, /*#__PURE__*/React.createElement(Card, null, /*#__PURE__*/React.createElement(StepDots, {
    count: READ_STEPS.length,
    current: step,
    seen: seen,
    onSelect: pick
  }), /*#__PURE__*/React.createElement(SeqDiagram, {
    laneWidth: 46,
    columns: [[/*#__PURE__*/React.createElement(NodeBox, {
      key: "m",
      label: "GFS master",
      sub: "/foo/bar \u2192 chunk 2ef0",
      state: st('master')
    })], [/*#__PURE__*/React.createElement(NodeBox, {
      key: "c",
      label: "GFS client",
      sub: "inside the application",
      state: st('client')
    })], [/*#__PURE__*/React.createElement(NodeBox, {
      key: "s",
      label: "Chunkserver",
      sub: "chunk 2ef0 \u2192 Linux file",
      state: st('chunkserver')
    })]],
    packets: [lane(0), lane(1)]
  }), /*#__PURE__*/React.createElement(Card, {
    well: true,
    pad: "var(--sp-4)",
    style: {
      fontSize: 'var(--fs-xs)',
      color: 'var(--text-body)'
    }
  }, cur ? cur.detail : 'Click step 1 to begin.')), /*#__PURE__*/React.createElement(Callout, null, /*#__PURE__*/React.createElement("b", null, "Why the master isn\u2019t a bottleneck:"), " clients only ever ask it ", /*#__PURE__*/React.createElement("i", null, "where"), " data is \u2014 never send or receive actual bytes through it. The client also caches the answer, so it doesn\u2019t ask again for the same chunk until the entry expires."));
}
window.ReadPathSection = ReadPathSection;
})(); } catch (e) { __ds_ns.__errors.push({ path: "ui_kits/interactive-notes/ReadPathSection.jsx", error: String((e && e.message) || e) }); }

// ui_kits/interactive-notes/ReviewSection.jsx
try { (() => {
const DS_rev = () => window.ClaudeDarkDesignSystem_2f5b4d;
const CARDS = [{
  front: 'Why 64 MB chunks?',
  back: 'Keeps the master’s metadata small enough for RAM and cuts the number of client→master round trips.'
}, {
  front: 'Does record append promise exactly-once?',
  back: 'No — at-least-once. Readers must tolerate duplicates and padding.',
  flag: 'Gotcha'
}, {
  front: 'What does the lease buy you?',
  back: 'A bounded window in which only one replica may act as primary, so a partitioned old primary cannot keep serving writes forever.'
}];
const CASES = [{
  id: 'primary',
  title: 'The primary chunkserver crashes mid-write',
  body: /*#__PURE__*/React.createElement("ol", {
    style: {
      margin: '6px 0 0',
      paddingLeft: 20
    }
  }, /*#__PURE__*/React.createElement("li", null, "Its lease expires and is not renewed."), /*#__PURE__*/React.createElement("li", null, "The master picks a new primary from the surviving replicas."), /*#__PURE__*/React.createElement("li", null, "Clients retry; partially written data is left as an inconsistent region."))
}, {
  id: 'secondary',
  title: 'A secondary never acknowledges',
  body: 'The primary reports failure to the client. The client retries the whole operation, which is why record append is at-least-once rather than exactly-once.'
}, {
  id: 'master',
  title: 'The master crashes',
  body: 'Operation log plus checkpoints are replayed on a replacement. Chunk locations are not persisted at all — chunkservers report what they hold when they check in.'
}];
const QUESTIONS = [{
  q: 'A client reads the same chunk twice in a second. How many times does it contact the master?',
  options: ['Twice — once per read', 'Once — the location is cached', 'Never — locations are in the filename'],
  correct: 1,
  explain: 'The client caches the chunk-location answer, so repeated reads of the same chunk skip the master entirely.'
}, {
  q: 'Two clients record-append to the same file concurrently. What does GFS promise?',
  options: ['A single defined region per append, at an offset GFS chooses', 'Byte-for-byte ordering as issued', 'Nothing at all'],
  correct: 0,
  explain: 'Each append lands atomically at an offset of GFS’s choosing — the offsets, not the ordering, are what the client gives up.'
}, {
  q: 'Why push write data along a chain rather than fanning it out?',
  options: ['To keep the master informed', 'So each machine spends its full outbound bandwidth moving data forward', 'Because TCP requires it'],
  correct: 1,
  explain: 'Chaining avoids splitting the client’s single uplink three ways; control flow still fans out from the primary.'
}];
function ReviewSection({
  onMastered
}) {
  const {
    Section,
    Card,
    Grid,
    Subhead,
    FlipCard,
    PrincipleCard,
    Accordion,
    MCQ,
    ScoreCard,
    Button,
    ButtonRow
  } = DS_rev();
  const [flipped, setFlipped] = React.useState([]);
  const [open, setOpen] = React.useState(['primary']);
  const [answers, setAnswers] = React.useState([null, null, null]);
  const [submitted, setSubmitted] = React.useState(false);
  const score = answers.reduce((a, v, i) => a + (v === QUESTIONS[i].correct ? 1 : 0), 0);
  const msg = score === 3 ? 'Clean sweep — you’ve genuinely got this.' : score >= 2 ? 'Solid. Re-skim whichever ones you missed.' : 'Worth another pass through sections 02 and 03 before moving on.';
  return /*#__PURE__*/React.createElement(React.Fragment, null, /*#__PURE__*/React.createElement(Section, {
    id: "failures",
    eyebrow: "04 \u2014 Leases & crashes",
    title: "What breaks, and what happens next",
    lede: "Every failure mode below is one the paper spells out. Open the ones you can\u2019t already answer from memory."
  }, /*#__PURE__*/React.createElement(Accordion, {
    items: CASES,
    openIds: open,
    onToggle: id => setOpen(o => o.includes(id) ? o.filter(x => x !== id) : [...o, id])
  })), /*#__PURE__*/React.createElement(Section, {
    id: "principles",
    eyebrow: "05 \u2014 Transferable ideas",
    title: "What to carry into the next system",
    lede: "Three ideas from this paper that keep reappearing for the rest of the course."
  }, /*#__PURE__*/React.createElement(Grid, {
    cols: 3
  }, /*#__PURE__*/React.createElement(PrincipleCard, {
    title: "Separate control flow from data flow",
    tags: ['GFS', 'MapReduce']
  }, "Ask the coordinator where the bytes are; never move the bytes through it."), /*#__PURE__*/React.createElement(PrincipleCard, {
    title: "Weaken the guarantee, not the system",
    tags: ['GFS', 'Raft']
  }, "At-least-once appends are cheap and correct enough when applications are written to expect them."), /*#__PURE__*/React.createElement(PrincipleCard, {
    title: "A lease bounds the damage",
    tags: ['GFS', 'Raft', 'Paxos']
  }, "Time-boxing authority turns \u201Cis it dead or just quiet?\u201D into a question you can wait out.")), /*#__PURE__*/React.createElement(Subhead, null, "Recall cards"), /*#__PURE__*/React.createElement(Grid, {
    cols: 3
  }, CARDS.map((c, i) => /*#__PURE__*/React.createElement(FlipCard, {
    key: i,
    height: 170,
    front: c.front,
    back: c.back,
    flag: c.flag,
    flipped: flipped.includes(i),
    onFlip: () => setFlipped(f => f.includes(i) ? f.filter(x => x !== i) : [...f, i])
  })))), /*#__PURE__*/React.createElement(Section, {
    id: "selftest",
    eyebrow: "06 \u2014 Self-test",
    title: "Three questions, no notes",
    lede: "Answer all three, then check. The explanation matters more than the score."
  }, QUESTIONS.map((qq, i) => /*#__PURE__*/React.createElement(MCQ, {
    key: i,
    question: qq.q,
    options: qq.options,
    correct: qq.correct,
    chosen: answers[i],
    explanation: qq.explain,
    onChoose: c => setAnswers(a => {
      const n = [...a];
      n[i] = c;
      return n;
    })
  })), /*#__PURE__*/React.createElement(ButtonRow, null, /*#__PURE__*/React.createElement(Button, {
    disabled: answers.some(a => a === null),
    onClick: () => {
      setSubmitted(true);
      onMastered && onMastered();
    }
  }, "Check my answers")), /*#__PURE__*/React.createElement(ScoreCard, {
    show: submitted,
    score: score,
    total: QUESTIONS.length,
    message: msg
  })));
}
window.ReviewSection = ReviewSection;
})(); } catch (e) { __ds_ns.__errors.push({ path: "ui_kits/interactive-notes/ReviewSection.jsx", error: String((e && e.message) || e) }); }

__ds_ns.Button = __ds_scope.Button;

__ds_ns.ButtonRow = __ds_scope.ButtonRow;

__ds_ns.Pills = __ds_scope.Pills;

__ds_ns.RangeControl = __ds_scope.RangeControl;

__ds_ns.StepDots = __ds_scope.StepDots;

__ds_ns.BarChart = __ds_scope.BarChart;

__ds_ns.CodeBlock = __ds_scope.CodeBlock;

__ds_ns.Tok = __ds_scope.Tok;

__ds_ns.DataTable = __ds_scope.DataTable;

__ds_ns.PullQuote = __ds_scope.PullQuote;

__ds_ns.StatCard = __ds_scope.StatCard;

__ds_ns.StatRow = __ds_scope.StatRow;

__ds_ns.StatGrid = __ds_scope.StatGrid;

__ds_ns.Badge = __ds_scope.Badge;

__ds_ns.Chip = __ds_scope.Chip;

__ds_ns.ChipRow = __ds_scope.ChipRow;

__ds_ns.NodeBox = __ds_scope.NodeBox;

__ds_ns.SeqDiagram = __ds_scope.SeqDiagram;

__ds_ns.StatusGrid = __ds_scope.StatusGrid;

__ds_ns.EventLog = __ds_scope.EventLog;

__ds_ns.Banner = __ds_scope.Banner;

__ds_ns.Callout = __ds_scope.Callout;

__ds_ns.ProgressBar = __ds_scope.ProgressBar;

__ds_ns.ScoreCard = __ds_scope.ScoreCard;

__ds_ns.Toast = __ds_scope.Toast;

__ds_ns.Card = __ds_scope.Card;

__ds_ns.Shell = __ds_scope.Shell;

__ds_ns.Footer = __ds_scope.Footer;

__ds_ns.Hero = __ds_scope.Hero;

__ds_ns.Section = __ds_scope.Section;

__ds_ns.Subhead = __ds_scope.Subhead;

__ds_ns.Grid = __ds_scope.Grid;

__ds_ns.Sidebar = __ds_scope.Sidebar;

__ds_ns.Accordion = __ds_scope.Accordion;

__ds_ns.FlipCard = __ds_scope.FlipCard;

__ds_ns.MCQ = __ds_scope.MCQ;

__ds_ns.PrincipleCard = __ds_scope.PrincipleCard;

})();
