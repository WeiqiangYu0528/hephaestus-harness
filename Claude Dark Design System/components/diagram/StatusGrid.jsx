export function StatusGrid({ count = 160, cols = 16, failed = [], gap = 5 }) {
  return (
    <div style={{display:'grid',gridTemplateColumns:`repeat(${cols}, 1fr)`,gap,margin:'18px 0 6px'}}>
      {Array.from({length:count},(_,i)=>{
        const bad = failed.includes(i);
        return <span key={i} style={{aspectRatio:'1',borderRadius:3,background:bad?'var(--state-bad)':'var(--surface-well)',border:`1px solid ${bad?'var(--state-bad)':'var(--border-subtle)'}`,transition:'all .25s var(--ease)'}} />;
      })}
    </div>
  );
}
export function EventLog({ lines = [], maxHeight = 130 }) {
  return (
    <div style={{marginTop:10,maxHeight,overflowY:'auto',font:'12px/1.6 var(--font-label)',color:'var(--text-muted)',background:'var(--surface-well)',border:'1px solid var(--border-subtle)',borderRadius:'var(--radius-sm)',padding:'10px 12px'}}>
      {lines.map((l,i)=><div key={i} style={{padding:'1px 0'}}>{l}</div>)}
    </div>
  );
}
