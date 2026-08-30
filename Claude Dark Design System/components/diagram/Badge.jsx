export function Badge({ children, tone = 'accent', outline = false }) {
  const c = tone === 'bad' ? 'var(--state-bad)' : tone === 'good' ? 'var(--state-good)' : 'var(--accent)';
  return (
    <span style={{display:'inline-block',font:'700 9.5px/1 var(--font-label)',textTransform:'uppercase',letterSpacing:'.03em',padding:'3px 7px',borderRadius:'var(--radius-xs)',background:outline?'transparent':c,border:outline?`1px solid var(--border-strong)`:'none',color:outline?c:'var(--text-on-accent)'}}>
      {children}
    </span>
  );
}
