export function ProgressBar({ value = 0, tone = 'accent', height = 10, duration = 'var(--dur-move)', label, segments }) {
  const color = tone === 'good' ? 'var(--state-good)' : tone === 'bad' ? 'var(--state-bad)' : 'var(--accent)';
  return (
    <div>
      <div style={{height,background:'var(--surface-well)',border:'1px solid var(--border-subtle)',borderRadius:height/2,overflow:'hidden',margin:'6px 0 2px',display:'flex'}}>
        {segments
          ? segments.map((s,i)=><div key={i} style={{height:'100%',width:`${s.value}%`,background:s.tone==='good'?'var(--state-good)':s.tone==='bad'?'var(--state-bad)':'var(--accent)',transition:`width ${duration} var(--ease)`}} />)
          : <div style={{height:'100%',width:`${value}%`,background:color,borderRadius:height/2,transition:`width ${duration} var(--ease)`}} />}
      </div>
      {label && <div style={{font:'500 10.5px var(--font-label)',color:'var(--text-muted)'}}>{label}</div>}
    </div>
  );
}
