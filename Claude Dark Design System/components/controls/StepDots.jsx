export function StepDots({ count, current = -1, seen = [], onSelect }) {
  return (
    <div style={{display:'flex',flexWrap:'wrap',gap:8,marginBottom:'var(--sp-4)'}}>
      {Array.from({length:count},(_,i)=>{
        const isCur = i === current, isSeen = seen.includes(i);
        return (
          <button key={i} type="button" onClick={onSelect && (()=>onSelect(i))}
            style={{width:30,height:30,borderRadius:'50%',background:isCur?'var(--accent)':'var(--surface-card)',border:`1px solid ${isCur||isSeen?'var(--accent)':'var(--border-subtle)'}`,display:'flex',alignItems:'center',justifyContent:'center',font:'600 12.5px var(--font-ui)',cursor:'pointer',color:isCur?'var(--text-on-accent)':isSeen?'var(--text-accent)':'var(--text-muted)',transition:'all var(--dur-fast) var(--ease)'}}>
            {i+1}
          </button>
        );
      })}
    </div>
  );
}
