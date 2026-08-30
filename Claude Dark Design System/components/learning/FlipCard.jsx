export function FlipCard({ front, back, flag, flipped = false, onFlip, height = 190 }) {
  const face = {position:'absolute',inset:0,backfaceVisibility:'hidden',borderRadius:'var(--radius)',border:'1px solid var(--border-subtle)',padding:'16px 18px',display:'flex',alignItems:'flex-start',overflowY:'auto'};
  return (
    <div onClick={onFlip} style={{perspective:1000,height,cursor:'pointer'}}>
      <div style={{position:'relative',width:'100%',height:'100%',transition:'transform .5s',transformStyle:'preserve-3d',transform:flipped?'rotateY(180deg)':'none'}}>
        <div style={{...face,background:'var(--surface-card)',font:'600 var(--fs-sm)/1.45 var(--font-display)',color:'var(--text-strong)'}}><div style={{width:'100%'}}>{front}</div></div>
        <div style={{...face,background:'var(--surface-well)',transform:'rotateY(180deg)',color:'var(--text-muted)',fontSize:'var(--fs-xs)'}}>
          <div style={{width:'100%'}}>
            {flag && <><span style={{display:'inline-block',font:'600 10.5px/1 var(--font-label)',textTransform:'uppercase',letterSpacing:'var(--tracking-label)',background:'transparent',border:'1px solid var(--border-strong)',color:'var(--text-accent)',padding:'3px 7px',borderRadius:'var(--radius-xs)',marginBottom:7}}>{flag}</span><br /></>}
            {back}
          </div>
        </div>
      </div>
    </div>
  );
}
