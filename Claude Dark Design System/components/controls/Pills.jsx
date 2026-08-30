export function Pills({ items = [], current, seen = [], onSelect }) {
  return (
    <div style={{display:'flex',flexWrap:'wrap',gap:8,marginBottom:16}}>
      {items.map((it)=>{
        const id = typeof it === 'string' ? it : it.id;
        const label = typeof it === 'string' ? it : it.label;
        const isCur = id === current, isSeen = seen.includes(id);
        return (
          <button key={id} type="button" onClick={onSelect && (()=>onSelect(id))}
            style={{padding:'7px 14px',borderRadius:'var(--radius-pill)',border:`1px solid ${isCur||isSeen?'var(--accent)':'var(--border-subtle)'}`,background:isCur?'var(--accent)':'var(--surface-card)',color:isCur?'var(--text-on-accent)':isSeen?'var(--text-accent)':'var(--text-muted)',font:'600 12.5px var(--font-label)',cursor:'pointer'}}>
            {label}
          </button>
        );
      })}
    </div>
  );
}
