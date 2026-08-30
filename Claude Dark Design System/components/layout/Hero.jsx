export function Hero({ kicker, title, sub, subs, children, sources }) {
  const paras = subs ?? (sub ? [sub] : []);
  return (
    <header style={{padding:'var(--sp-8) 0 var(--sp-7)'}}>
      <div style={{width:'100%',maxWidth:'var(--shell)',marginInline:'auto',paddingInline:'var(--gutter)'}}>
        {kicker && <p style={{display:'block',font:'600 var(--fs-micro)/var(--lh-ui) var(--font-label)',textTransform:'uppercase',letterSpacing:'.1em',color:'var(--text-accent)',margin:'0 0 var(--sp-3)'}}>{kicker}</p>}
        <h1 style={{font:'600 var(--fs-h1)/var(--lh-tight) var(--font-display)',letterSpacing:'var(--tracking-display)',color:'var(--text-strong)',margin:'0 0 var(--sp-4)',maxWidth:'26ch'}}>{title}</h1>
        {paras.map((p,i)=>(
          <p key={i} style={{color:'var(--text-muted)',font:'400 var(--fs-lg)/var(--lh-body) var(--font-ui)',maxWidth:'var(--measure-prose)',margin:'0 0 var(--sp-5)'}}>{p}</p>
        ))}
        {children}
        {sources && <p style={{font:'400 var(--fs-xs)/var(--lh-ui) var(--font-ui)',color:'var(--text-muted)',paddingTop:'var(--sp-5)',borderTop:'1px solid var(--border-subtle)'}}>{sources}</p>}
      </div>
    </header>
  );
}
