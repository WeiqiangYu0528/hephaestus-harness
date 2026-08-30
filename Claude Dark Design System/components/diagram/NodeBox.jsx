export function NodeBox({ label, sub, state = 'idle', strong = false, style }) {
  const s = {
    idle:{border:'var(--border-subtle)',bg:'var(--surface-card)',fg:'var(--text-muted)'},
    hot:{border:'var(--accent)',bg:'var(--tint-accent)',fg:'var(--text-strong)'},
    broken:{border:'var(--state-bad)',bg:'var(--tint-bad)',fg:'var(--state-bad)'},
    good:{border:'var(--state-good)',bg:'var(--tint-good)',fg:'var(--state-good)'},
  }[state];
  return (
    <div style={{border:`${strong?'var(--border-width-strong)':'1px'} solid ${s.border}`,borderRadius:'var(--radius)',background:s.bg,padding:'11px 10px',font:'600 12.5px var(--font-ui)',color:s.fg,textAlign:'center',transition:'all var(--dur-base) var(--ease)',...style}}>
      {label}
      {sub && <span style={{display:'block',font:'400 11px var(--font-label)',color:'var(--text-muted)',marginTop:4}}>{sub}</span>}
    </div>
  );
}
