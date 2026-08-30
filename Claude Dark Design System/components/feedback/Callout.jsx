export function Callout({ tone = 'accent', style, children }) {
  const edge = tone === 'good' ? 'var(--state-good)' : tone === 'bad' ? 'var(--state-bad)' : 'var(--accent)';
  return (
    <div style={{background:'var(--surface-well)',border:'1px solid var(--border-subtle)',borderLeft:`var(--border-accent) solid ${edge}`,borderRadius:'0 var(--radius) var(--radius) 0',padding:'14px 18px',margin:'16px 0',font:'400 var(--fs-sm)/1.6 var(--font-ui)',color:'var(--text-body)',...style}}>
      {children}
    </div>
  );
}
