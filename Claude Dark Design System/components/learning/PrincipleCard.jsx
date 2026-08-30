export function PrincipleCard({ title, children, tags = [] }) {
  return (
    <div style={{background:'var(--surface-card)',border:'1px solid var(--border-subtle)',borderRadius:'var(--radius)',padding:17}}>
      <h4 style={{margin:'0 0 7px',font:'600 var(--fs-sm)/1.35 var(--font-display)',color:'var(--text-strong)'}}>{title}</h4>
      <p style={{margin:'0 0 10px',color:'var(--text-muted)',fontSize:'var(--fs-xs)'}}>{children}</p>
      {tags.length>0 && (
        <div style={{display:'flex',flexWrap:'wrap',gap:6}}>
          {tags.map((t,i)=><span key={i} style={{font:'500 10.5px/1 var(--font-label)',textTransform:'uppercase',letterSpacing:'.03em',background:'var(--surface-well)',border:'1px solid var(--border-subtle)',padding:'4px 8px',borderRadius:'var(--radius-pill)',color:'var(--text-muted)'}}>{t}</span>)}
        </div>
      )}
    </div>
  );
}
