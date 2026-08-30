export function Toast({ show = false, children }) {
  if (!show) return null;
  return (
    <div style={{position:'fixed',bottom:24,left:'50%',transform:'translateX(-50%)',background:'var(--surface-card)',border:'1px solid var(--accent)',color:'var(--text-strong)',padding:'11px 18px',borderRadius:'var(--radius)',font:'600 var(--fs-xs) var(--font-ui)',boxShadow:'var(--shadow-float)',zIndex:100}}>
      {children}
    </div>
  );
}
