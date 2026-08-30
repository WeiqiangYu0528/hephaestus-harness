export function BarChart({ rows = [], labelWidth = 170, max }) {
  const peak = max ?? Math.max(...rows.map(r=>r.value), 1);
  return (
    <div style={{marginTop:14,display:'flex',flexDirection:'column',gap:10}}>
      {rows.map((r,i)=>(
        <div key={i} style={{display:'flex',alignItems:'center',gap:10,font:'400 var(--fs-xs) var(--font-ui)',color:'var(--text-muted)'}}>
          <span style={{width:labelWidth,flexShrink:0}}>{r.label}</span>
          <span style={{flex:1,height:14,background:'var(--surface-well)',borderRadius:7,overflow:'hidden',border:'1px solid var(--border-subtle)'}}>
            <span style={{display:'block',height:'100%',width:`${(r.value/peak)*100}%`,background:r.tone==='bad'?'var(--state-bad)':r.tone==='good'?'var(--state-good)':'var(--accent)',borderRadius:7,transition:'width var(--dur-move) var(--ease)'}} />
          </span>
          <span style={{width:90,textAlign:'right',font:'600 12px var(--font-label)',color:'var(--text-strong)'}}>{r.display ?? r.value}</span>
        </div>
      ))}
    </div>
  );
}
