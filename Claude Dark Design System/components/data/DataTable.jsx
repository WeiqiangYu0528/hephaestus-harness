export function DataTable({ columns = [], rows = [], rowHeaders = false }) {
  return (
    <table style={{width:'100%',borderCollapse:'collapse',fontSize:'var(--fs-xs)',margin:'18px 0'}}>
      <thead>
        <tr>{columns.map((c,i)=>(
          <th key={i} style={{border:'1px solid var(--border-subtle)',padding:12,background:'var(--surface-well)',font:'600 12px var(--font-label)',textTransform:'uppercase',letterSpacing:'.03em',color:'var(--text-muted)',textAlign:i===0&&rowHeaders?'left':'center'}}>{c}</th>
        ))}</tr>
      </thead>
      <tbody>
        {rows.map((r,ri)=>(
          <tr key={ri}>{r.map((cell,ci)=>(
            ci===0 && rowHeaders
              ? <th key={ci} style={{border:'1px solid var(--border-subtle)',padding:12,background:'var(--surface-well)',font:'600 12.5px var(--font-ui)',color:'var(--text-strong)',textAlign:'left',whiteSpace:'nowrap'}}>{cell}</th>
              : <td key={ci} style={{border:'1px solid var(--border-subtle)',padding:12,textAlign:'center',verticalAlign:'middle',font:'600 13px var(--font-ui)',color:'var(--text-muted)',background:'var(--surface-card)'}}>{cell}</td>
          ))}</tr>
        ))}
      </tbody>
    </table>
  );
}
