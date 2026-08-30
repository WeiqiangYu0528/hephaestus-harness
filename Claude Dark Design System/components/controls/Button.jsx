export function Button({ variant = 'solid', active = false, disabled = false, onClick, style, children }) {
  const base = {fontFamily:'var(--font-ui)',fontSize:'var(--fs-xs)',fontWeight:600,cursor:disabled?'not-allowed':'pointer',borderRadius:'var(--radius-sm)',padding:'9px 15px',transition:'background var(--dur-fast) var(--ease), border-color var(--dur-fast) var(--ease)',opacity:disabled?.4:1};
  const skin = variant === 'ghost'
    ? {background:active?'var(--surface-well)':'transparent',border:`1px solid ${active?'var(--accent)':'var(--border-subtle)'}`,color:active?'var(--text-accent)':'var(--text-body)'}
    : {background:'var(--accent)',border:'1px solid var(--accent)',color:'var(--text-on-accent)'};
  return <button type="button" disabled={disabled} onClick={onClick} style={{...base,...skin,...style}}>{children}</button>;
}
export function ButtonRow({ children }) {
  return <div style={{display:'flex',flexWrap:'wrap',gap:'var(--sp-2)',margin:'var(--sp-4) 0'}}>{children}</div>;
}
