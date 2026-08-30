export function ScoreCard({ score, total, message, show = true }) {
  if (!show) return null;
  return (
    <div style={{marginTop:'var(--sp-4)',padding:17,borderRadius:'var(--radius)',background:'var(--surface-well)',border:'1px solid var(--border-subtle)'}}>
      <div style={{font:'600 26px/1 var(--font-display)',color:'var(--text-strong)'}}>{score} / {total}</div>
      {message && <div style={{marginTop:6,color:'var(--text-muted)',fontSize:'var(--fs-xs)'}}>{message}</div>}
    </div>
  );
}
