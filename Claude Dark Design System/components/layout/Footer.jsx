export function Footer({ children }) {
  return (
    <footer style={{borderTop:'1px solid var(--border-subtle)',marginTop:'var(--sp-6)',padding:'var(--sp-6) 0 var(--sp-9)'}}>
      <div style={{width:'100%',maxWidth:'var(--shell)',marginInline:'auto',paddingInline:'var(--gutter)'}}>
        <p style={{font:'400 var(--fs-xs)/var(--lh-ui) var(--font-ui)',color:'var(--text-muted)',margin:0}}>{children}</p>
      </div>
    </footer>
  );
}
