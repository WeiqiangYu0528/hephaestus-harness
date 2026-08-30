const DS_rp = () => window.ClaudeDarkDesignSystem_2f5b4d;
const READ_STEPS = [
  {detail:'The application calls read(filename, byte range). The GFS client library translates that byte range into a chunk index — filename plus chunk index is all the master needs.', hot:'client', packet:null},
  {detail:'The client asks the master: where is chunk index 3 of /foo/bar? This is a metadata request only — no file data ever crosses this link.', hot:'master', packet:{lane:0,pos:0}},
  {detail:'The master looks up the chunk handle (2ef0) and the list of chunkservers holding replicas, and replies. The client caches this answer.', hot:'master', packet:{lane:0,pos:100}},
  {detail:'The client picks the closest replica — network topology matters here — and sends it the chunk handle and byte range.', hot:'client', packet:{lane:1,pos:0}},
  {detail:'The chunkserver reads the chunk from its local Linux filesystem. A chunk is just an ordinary file on an ordinary disk.', hot:'chunkserver', packet:{lane:1,pos:100}},
  {detail:'The bytes go straight back to the client. The master never touched them, which is exactly why one master can serve a cluster of hundreds of chunkservers.', hot:'client', packet:{lane:1,pos:0}},
];
function ReadPathSection({ onMastered }) {
  const { Section, Card, Callout, StepDots, SeqDiagram, NodeBox } = DS_rp();
  const [step, setStep] = React.useState(-1);
  const [seen, setSeen] = React.useState([]);
  function pick(i) {
    setStep(i);
    setSeen(s => { const next = s.includes(i) ? s : [...s, i]; if (next.length === READ_STEPS.length) onMastered && onMastered(); return next; });
  }
  const cur = READ_STEPS[step];
  const st = (name) => cur && cur.hot === name ? 'hot' : 'idle';
  const lane = (i) => cur && cur.packet && cur.packet.lane === i ? {show:true,pos:cur.packet.pos} : {show:false};
  return (
    <Section id="architecture" eyebrow="02 — Figure 1: GFS architecture" title="What happens when a client reads a file?"
      lede="One master holds all the metadata. Hundreds of chunkservers hold the actual bytes, each chunk replicated on three of them. Click through the six steps of a simple read.">
      <Card>
        <StepDots count={READ_STEPS.length} current={step} seen={seen} onSelect={pick} />
        <SeqDiagram laneWidth={46}
          columns={[
            [<NodeBox key="m" label="GFS master" sub="/foo/bar → chunk 2ef0" state={st('master')} />],
            [<NodeBox key="c" label="GFS client" sub="inside the application" state={st('client')} />],
            [<NodeBox key="s" label="Chunkserver" sub="chunk 2ef0 → Linux file" state={st('chunkserver')} />],
          ]}
          packets={[lane(0), lane(1)]} />
        <Card well pad="var(--sp-4)" style={{fontSize:'var(--fs-xs)',color:'var(--text-body)'}}>{cur ? cur.detail : 'Click step 1 to begin.'}</Card>
      </Card>
      <Callout><b>Why the master isn’t a bottleneck:</b> clients only ever ask it <i>where</i> data is — never send or receive actual bytes through it. The client also caches the answer, so it doesn’t ask again for the same chunk until the entry expires.</Callout>
    </Section>
  );
}
window.ReadPathSection = ReadPathSection;
