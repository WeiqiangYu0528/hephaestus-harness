export function Section({ id, eyebrow, title, lede, first = false, children }) {
  return (
    <section id={id} style={{padding:'var(--sp-8) 0',borderTop:first?'none':'1px solid var(--border-subtle)',scrollMarginTop:96}}>
      {eyebrow && <span style={{display:'block',font:'600 var(--fs-micro)/var(--lh-ui) var(--font-label)',textTransform:'uppercase',letterSpacing:'var(--tracking-eyebrow)',color:'var(--text-accent)',marginBottom:'var(--sp-2)'}}>{eyebrow}</span>}
      {title && <h2 style={{font:'600 var(--fs-h2)/var(--lh-head) var(--font-display)',letterSpacing:'var(--tracking-head)',color:'var(--text-strong)',margin:'0 0 var(--sp-3)'}}>{title}</h2>}
      {lede && <p style={{color:'var(--text-muted)',font:'400 var(--fs-base)/var(--lh-body) var(--font-ui)',maxWidth:'var(--measure-prose)',margin:'0 0 var(--sp-6)'}}>{lede}</p>}
      {children}
    </section>
  );
}
export function Subhead({ children }) {
  return <h3 style={{font:'600 var(--fs-h3)/var(--lh-head) var(--font-display)',color:'var(--text-strong)',margin:'var(--sp-6) 0 var(--sp-2)'}}>{children}</h3>;
}
export function Grid({ cols = 2, children }) {
  return <div style={{display:'grid',gridTemplateColumns:`repeat(${cols}, minmax(0,1fr))`,gap:cols>2?'var(--sp-3)':'var(--sp-4)'}}>{children}</div>;
}
