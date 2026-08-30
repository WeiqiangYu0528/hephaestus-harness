export function Chip({ children, tone = 'default', mono = true, sub }) {
  const c = {default:'var(--border-strong)',accent:'var(--accent)',info:'var(--code-fn)',good:'var(--state-good)',bad:'var(--state-bad)'}[tone];
  const fg = tone==='default' ? 'var(--text-body)' : c;
  return (
    <span style={{display:'inline-flex',flexDirection:sub?'column':'row',alignItems:'center',gap:sub?2:6,font:`600 12px ${mono?'var(--font-label)':'var(--font-ui)'}`,padding:sub?'6px 12px':'6px 12px',borderRadius:'var(--radius-pill)',border:`1px solid ${c}`,color:fg,background:'var(--surface-card)'}}>
      {children}
      {sub && <span style={{font:'400 10.5px var(--font-label)',color:'var(--text-muted)'}}>{sub}</span>}
    </span>
  );
}
export function ChipRow({ children }) {
  return <div style={{display:'flex',flexWrap:'wrap',gap:10,marginBottom:14}}>{children}</div>;
}
