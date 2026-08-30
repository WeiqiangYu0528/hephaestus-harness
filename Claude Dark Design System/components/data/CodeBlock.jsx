export function CodeBlock({ label, children }) {
  return (
    <div>
      {label && <span style={{display:'block',font:'500 var(--fs-micro)/var(--lh-ui) var(--font-label)',textTransform:'uppercase',letterSpacing:'var(--tracking-eyebrow)',color:'var(--text-muted)',background:'var(--surface-card)',border:'1px solid var(--border-subtle)',borderBottom:'none',borderRadius:'var(--radius) var(--radius) 0 0',padding:'var(--sp-2) var(--sp-4)'}}>{label}</span>}
      <pre style={{background:'var(--surface-well)',border:'1px solid var(--border-subtle)',borderRadius:label?'0 0 var(--radius) var(--radius)':'var(--radius)',marginTop:label?-1:0,padding:'var(--sp-4)',overflowX:'auto',font:'13px/1.65 var(--font-label)',marginBottom:'var(--sp-5)'}}>{children}</pre>
    </div>
  );
}
export function Tok({ kind, children }) {
  const map = {kw:'var(--code-kw)',fn:'var(--code-fn)',str:'var(--code-str)',cmt:'var(--code-cmt)',num:'var(--code-num)'};
  return <span style={{color:map[kind],fontStyle:kind==='cmt'?'italic':'normal'}}>{children}</span>;
}
