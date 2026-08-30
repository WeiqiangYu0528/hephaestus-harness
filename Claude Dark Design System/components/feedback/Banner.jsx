export function Banner({ tone = 'bad', show = true, children }) {
  if (!show) return null;
  const c = tone === 'good' ? 'var(--state-good)' : 'var(--state-bad)';
  const fill = tone === 'good' ? 'var(--tint-good)' : 'var(--tint-bad)';
  return (
    <div style={{marginTop:14,padding:'11px 14px',borderRadius:'var(--radius)',background:fill,border:`1px solid ${c}`,color:c,font:'600 var(--fs-xs) var(--font-ui)'}}>
      {children}
    </div>
  );
}
