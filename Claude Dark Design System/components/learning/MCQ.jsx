export function MCQ({ question, options = [], correct, chosen = null, explanation, onChoose }) {
  const answered = chosen !== null && chosen !== undefined;
  return (
    <div style={{border:'1px solid var(--border-subtle)',borderRadius:'var(--radius)',padding:'15px 16px',background:'var(--surface-well)',marginTop:'var(--sp-3)'}}>
      <div style={{font:'600 var(--fs-sm)/1.4 var(--font-ui)',color:'var(--text-strong)',marginBottom:11}}>{question}</div>
      {options.map((o,i)=>{
        const isRight = i === correct, picked = i === chosen;
        const state = !answered ? null : isRight ? 'correct' : picked ? 'wrong' : null;
        return (
          <button key={i} type="button" disabled={answered} onClick={onChoose && (()=>onChoose(i))}
            style={{display:'block',width:'100%',textAlign:'left',background:state==='correct'?'var(--tint-good)':state==='wrong'?'var(--tint-bad)':'var(--surface-card)',border:`1px solid ${state==='correct'?'var(--state-good)':state==='wrong'?'var(--state-bad)':'var(--border-subtle)'}`,borderRadius:'var(--radius-sm)',padding:'9px 12px',marginBottom:7,color:'var(--text-body)',cursor:answered?'default':'pointer',fontSize:'var(--fs-xs)',fontFamily:'var(--font-ui)'}}>
            {o}
          </button>
        );
      })}
      {answered && explanation && <div style={{marginTop:9,fontSize:'var(--fs-xs)',color:'var(--text-muted)'}}>{explanation}</div>}
    </div>
  );
}
