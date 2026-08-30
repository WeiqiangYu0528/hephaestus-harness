export function Accordion({ items = [], openIds = [], onToggle }) {
  return (
    <div>
      {items.map((it)=>{
        const open = openIds.includes(it.id);
        return (
          <div key={it.id} style={{border:'1px solid var(--border-subtle)',borderRadius:'var(--radius)',marginBottom:8,overflow:'hidden',background:'var(--surface-card)'}}>
            <button type="button" onClick={onToggle && (()=>onToggle(it.id))}
              style={{width:'100%',textAlign:'left',background:open?'var(--surface-well)':'transparent',border:'none',padding:'14px 16px',font:'600 var(--fs-sm) var(--font-ui)',color:'var(--text-strong)',cursor:'pointer',display:'flex',justifyContent:'space-between',alignItems:'center',gap:10}}>
              <span>{it.title}</span>
              <span style={{color:'var(--text-muted)',flexShrink:0,transition:'transform var(--dur-base) var(--ease)',transform:open?'rotate(180deg)':'none'}}>⌄</span>
            </button>
            <div style={{maxHeight:open?600:0,overflow:'hidden',transition:'max-height var(--dur-slow) var(--ease)'}}>
              <div style={{padding:'0 16px 16px',fontSize:'var(--fs-xs)',color:'var(--text-muted)'}}>{it.body}</div>
            </div>
          </div>
        );
      })}
    </div>
  );
}
