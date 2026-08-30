export function SeqDiagram({ columns = [], packets = [], laneWidth = 68 }) {
  const cols = [];
  columns.forEach((col,i)=>{
    if (i>0) {
      const p = packets[i-1] || {};
      cols.push(
        <div key={`net${i}`} style={{position:'relative',borderLeft:'1px dashed var(--border-strong)',borderRight:'1px dashed var(--border-strong)',minHeight:150}}>
          <span style={{position:'absolute',top:'50%',left:`${p.pos ?? 50}%`,width:11,height:11,borderRadius:'50%',background:p.lost?'var(--state-bad)':'var(--accent)',opacity:p.show?1:0,transform:'translate(-50%,-50%)',transition:'left var(--dur-move) var(--ease-linear), opacity var(--dur-slow) var(--ease)'}} />
        </div>
      );
    }
    cols.push(<div key={`col${i}`} style={{display:'flex',flexDirection:'column',gap:10,justifyContent:'center'}}>{col}</div>);
  });
  const template = columns.map((_,i)=> i===0 ? '1fr' : `${laneWidth}px 1fr`).join(' ');
  return <div style={{display:'grid',gridTemplateColumns:template,gap:10,margin:'16px 0'}}>{cols}</div>;
}
