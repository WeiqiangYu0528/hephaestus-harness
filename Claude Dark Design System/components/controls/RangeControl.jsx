export function RangeControl({ min = 0, max = 100, step = 1, value, ticks = [], onChange, label }) {
  return (
    <div style={{margin:'20px 0 8px'}}>
      {label && <span style={{display:'block',font:'500 var(--fs-micro)/var(--lh-ui) var(--font-label)',textTransform:'uppercase',letterSpacing:'.07em',color:'var(--text-muted)',marginBottom:6}}>{label}</span>}
      <input type="range" min={min} max={max} step={step} value={value}
        onChange={onChange && ((e)=>onChange(Number(e.target.value)))}
        style={{width:'100%',accentColor:'var(--accent)',height:22}} />
      {ticks.length > 0 && (
        <div style={{display:'flex',justifyContent:'space-between',font:'500 10.5px var(--font-label)',color:'var(--text-muted)',marginTop:2}}>
          {ticks.map((t,i)=><span key={i}>{t}</span>)}
        </div>
      )}
    </div>
  );
}
