export function Sidebar({ brand, items = [], current, done = [], progressLabel, showProgress = true, onNavigate }) {
  const pct = items.length ? Math.round((done.length / items.length) * 100) : 0;
  const label = progressLabel ?? `${done.length} / ${items.length} mastered`;
  return (
    <aside style={{position:'fixed',top:0,left:0,bottom:0,width:'var(--sidebar-w)',zIndex:50,display:'flex',flexDirection:'column',padding:'26px 20px',background:'var(--surface-page)',borderRight:'1px solid var(--border-subtle)',overflowY:'auto'}}>
      <span style={{font:'600 17px/1.3 var(--font-display)',color:'var(--text-strong)',whiteSpace:'pre-line'}}>{brand}</span>
      <nav style={{display:'flex',flexDirection:'column',gap:1,marginTop:30}}>
        {items.map((it) => {
          const isDone = done.includes(it.id);
          const isCur = current === it.id;
          return (
            <a key={it.id} href={`#${it.id}`} onClick={onNavigate && ((e) => onNavigate(it.id, e))}
              style={{font:'400 var(--fs-xs)/1.4 var(--font-ui)',color:isDone||isCur?'var(--text-accent)':'var(--text-muted)',textDecoration:'none',padding:'8px 10px',borderRadius:6,borderLeft:`2px solid ${isDone||isCur?'var(--accent)':'transparent'}`,background:isCur?'var(--surface-well)':'transparent'}}>
              {it.label}
            </a>
          );
        })}
      </nav>
      <div style={{flex:1,minHeight:20}} />
      {showProgress && (
        <div style={{paddingTop:16,borderTop:'1px solid var(--border-subtle)'}}>
          <div style={{height:4,background:'var(--border-subtle)',borderRadius:4,overflow:'hidden',marginBottom:8}}>
            <div style={{height:'100%',width:`${pct}%`,background:'var(--accent)',transition:'width .5s var(--ease)'}} />
          </div>
          <div style={{font:'500 var(--fs-micro)/var(--lh-ui) var(--font-label)',textTransform:'uppercase',letterSpacing:'.07em',color:'var(--text-muted)',whiteSpace:'nowrap',fontVariantNumeric:'tabular-nums'}}>{label}</div>
        </div>
      )}
    </aside>
  );
}
