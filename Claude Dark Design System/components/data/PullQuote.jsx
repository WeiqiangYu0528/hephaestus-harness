export function PullQuote({ children, cite }) {
  return (
    <figure style={{borderLeft:'2px solid var(--border-strong)',paddingLeft:'var(--sp-4)',margin:'var(--sp-6) 0'}}>
      <blockquote style={{margin:0,font:'400 var(--fs-lg)/var(--lh-body) var(--font-display)',color:'var(--text-body)'}}>{children}</blockquote>
      {cite && <figcaption style={{marginTop:'var(--sp-2)',font:'400 var(--fs-xs)/var(--lh-ui) var(--font-ui)',color:'var(--text-muted)'}}>{cite}</figcaption>}
    </figure>
  );
}
