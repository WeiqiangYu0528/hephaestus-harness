const DS_hook = () => window.ClaudeDarkDesignSystem_2f5b4d;
function HookSection({ onMastered }) {
  const { Section, Card, Grid, Callout, Button, ButtonRow, StatusGrid, EventLog, PullQuote } = DS_hook();
  const [failed, setFailed] = React.useState([]);
  const [log, setLog] = React.useState([]);
  const [running, setRunning] = React.useState(false);
  const REASONS = ['disk sector unreadable','stopped answering heartbeats','power supply fault','memory corruption detected','kernel panic on write','network link flapping'];
  function run() {
    setRunning(true); setFailed([]); setLog([]);
    let n = 0;
    const tick = setInterval(() => {
      n++;
      const idx = Math.floor(Math.random()*160);
      const node = 'cs-' + String(Math.floor(Math.random()*900)+100);
      setFailed(f => f.includes(idx) ? f : [...f, idx]);
      setLog(l => [<span key={n}><b style={{color:'var(--state-bad)'}}>{node}</b> {REASONS[n % REASONS.length]}</span>, ...l]);
      if (n >= 14) { clearInterval(tick); setRunning(false); onMastered && onMastered(); }
    }, 240);
  }
  return (
    <Section first id="hook" eyebrow="01 — Why does Google need its own filesystem?" title="Component failure is the norm, not the exception"
      lede="GFS runs on hundreds to thousands of cheap, ordinary machines — not because Google couldn’t afford better hardware, but because at that scale, something is always broken. The whole design starts from that one uncomfortable fact.">
      <Card>
        <ButtonRow><Button onClick={run} disabled={running}>▶ Simulate a day at Google scale (1,000+ machines)</Button></ButtonRow>
        <StatusGrid count={160} cols={16} failed={failed} />
        <div style={{display:'flex',alignItems:'baseline',gap:12,marginTop:14}}>
          <span style={{font:'700 34px/1 var(--font-mono)',color:'var(--state-bad)'}}>{failed.length}</span>
          <span style={{font:'500 var(--fs-xs) var(--font-sans)',color:'var(--text-muted)'}}>component failures logged today<br/>— out of 160 machines shown</span>
        </div>
        {log.length > 0 && <EventLog lines={log} />}
      </Card>
      <Callout><b>From the paper’s own assumptions:</b> component failures are the norm rather than the exception — the quantity of commodity components virtually guarantees that some are not functional at any given time. Monitoring, error detection, fault tolerance and automatic recovery aren’t nice-to-haves here; they’re the entire point of the system.</Callout>
      <Grid cols={2}>
        <Card><p style={{margin:'0 0 8px'}}><b>Few, huge files</b> — millions of files, each often 100 MB or larger, rather than billions of small ones.</p><p style={{margin:0}}><b>Appends, not overwrites</b> — once written, files are mostly only appended to and read, often sequentially.</p></Card>
        <Card><p style={{margin:'0 0 8px'}}><b>Throughput over latency</b> — applications care about processing bulk data at a high sustained rate.</p><p style={{margin:0}}><b>Co-designed apps</b> — GFS isn’t POSIX. Applications are written <i>knowing</i> its quirks.</p></Card>
      </Grid>
      <PullQuote cite="Ghemawat, Gobioff & Leung, The Google File System (SOSP ’03)">Component failures are the norm rather than the exception.</PullQuote>
    </Section>
  );
}
window.HookSection = HookSection;
