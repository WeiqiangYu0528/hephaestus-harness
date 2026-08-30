export function Card({ well = false, dashed = false, pad = 'var(--sp-5)', style, children }) {
  return (
    <div style={{background:well?'var(--surface-well)':'var(--surface-card)',border:`1px ${dashed?'dashed':'solid'} ${dashed?'var(--border-strong)':'var(--border-subtle)'}`,borderRadius:'var(--radius)',padding:pad,...style}}>
      {children}
    </div>
  );
}
export function Shell({ children, style }) {
  return <div style={{width:'100%',maxWidth:'var(--shell)',marginInline:'auto',paddingInline:'var(--gutter)',...style}}>{children}</div>;
}
