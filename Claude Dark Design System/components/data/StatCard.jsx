export function StatCard({ label, value, tone = 'default', size = 'lg' }) {
  const color = tone === 'good' ? 'var(--state-good)' : tone === 'bad' ? 'var(--state-bad)' : 'var(--text-strong)';
  return (
    <div style={{flex:1,minWidth:size==='lg'?150:120,border:'1px solid var(--border-subtle)',borderRadius:'var(--radius)',padding:size==='lg'?'14px 16px':'12px 14px',background:'var(--surface-card)'}}>
      <div style={{font:'500 10.5px var(--font-label)',textTransform:'uppercase',letterSpacing:'.04em',color:'var(--text-muted)',marginBottom:size==='lg'?6:4}}>{label}</div>
      <div style={{font:`700 ${size==='lg'?'24px/1.1':'19px'} var(--font-display)`,color}}>{value}</div>
    </div>
  );
}
export function StatRow({ children }) {
  return <div style={{display:'flex',flexWrap:'wrap',gap:14,margin:'18px 0'}}>{children}</div>;
}
export function StatGrid({ cols = 3, children }) {
  return <div style={{display:'grid',gridTemplateColumns:`repeat(${cols}, minmax(0,1fr))`,gap:10,marginTop:14}}>{children}</div>;
}
