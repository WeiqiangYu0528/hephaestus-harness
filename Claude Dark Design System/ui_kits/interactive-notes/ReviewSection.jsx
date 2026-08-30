const DS_rev = () => window.ClaudeDarkDesignSystem_2f5b4d;
const CARDS = [
  {front:'Why 64 MB chunks?', back:'Keeps the master’s metadata small enough for RAM and cuts the number of client→master round trips.'},
  {front:'Does record append promise exactly-once?', back:'No — at-least-once. Readers must tolerate duplicates and padding.', flag:'Gotcha'},
  {front:'What does the lease buy you?', back:'A bounded window in which only one replica may act as primary, so a partitioned old primary cannot keep serving writes forever.'},
];
const CASES = [
  {id:'primary', title:'The primary chunkserver crashes mid-write', body:<ol style={{margin:'6px 0 0',paddingLeft:20}}><li>Its lease expires and is not renewed.</li><li>The master picks a new primary from the surviving replicas.</li><li>Clients retry; partially written data is left as an inconsistent region.</li></ol>},
  {id:'secondary', title:'A secondary never acknowledges', body:'The primary reports failure to the client. The client retries the whole operation, which is why record append is at-least-once rather than exactly-once.'},
  {id:'master', title:'The master crashes', body:'Operation log plus checkpoints are replayed on a replacement. Chunk locations are not persisted at all — chunkservers report what they hold when they check in.'},
];
const QUESTIONS = [
  {q:'A client reads the same chunk twice in a second. How many times does it contact the master?', options:['Twice — once per read','Once — the location is cached','Never — locations are in the filename'], correct:1, explain:'The client caches the chunk-location answer, so repeated reads of the same chunk skip the master entirely.'},
  {q:'Two clients record-append to the same file concurrently. What does GFS promise?', options:['A single defined region per append, at an offset GFS chooses','Byte-for-byte ordering as issued','Nothing at all'], correct:0, explain:'Each append lands atomically at an offset of GFS’s choosing — the offsets, not the ordering, are what the client gives up.'},
  {q:'Why push write data along a chain rather than fanning it out?', options:['To keep the master informed','So each machine spends its full outbound bandwidth moving data forward','Because TCP requires it'], correct:1, explain:'Chaining avoids splitting the client’s single uplink three ways; control flow still fans out from the primary.'},
];
function ReviewSection({ onMastered }) {
  const { Section, Card, Grid, Subhead, FlipCard, PrincipleCard, Accordion, MCQ, ScoreCard, Button, ButtonRow } = DS_rev();
  const [flipped, setFlipped] = React.useState([]);
  const [open, setOpen] = React.useState(['primary']);
  const [answers, setAnswers] = React.useState([null,null,null]);
  const [submitted, setSubmitted] = React.useState(false);
  const score = answers.reduce((a,v,i)=> a + (v === QUESTIONS[i].correct ? 1 : 0), 0);
  const msg = score === 3 ? 'Clean sweep — you’ve genuinely got this.' : score >= 2 ? 'Solid. Re-skim whichever ones you missed.' : 'Worth another pass through sections 02 and 03 before moving on.';
  return (
    <React.Fragment>
      <Section id="failures" eyebrow="04 — Leases &amp; crashes" title="What breaks, and what happens next"
        lede="Every failure mode below is one the paper spells out. Open the ones you can’t already answer from memory.">
        <Accordion items={CASES} openIds={open} onToggle={(id)=>setOpen(o=>o.includes(id)?o.filter(x=>x!==id):[...o,id])} />
      </Section>
      <Section id="principles" eyebrow="05 — Transferable ideas" title="What to carry into the next system"
        lede="Three ideas from this paper that keep reappearing for the rest of the course.">
        <Grid cols={3}>
          <PrincipleCard title="Separate control flow from data flow" tags={['GFS','MapReduce']}>Ask the coordinator where the bytes are; never move the bytes through it.</PrincipleCard>
          <PrincipleCard title="Weaken the guarantee, not the system" tags={['GFS','Raft']}>At-least-once appends are cheap and correct enough when applications are written to expect them.</PrincipleCard>
          <PrincipleCard title="A lease bounds the damage" tags={['GFS','Raft','Paxos']}>Time-boxing authority turns “is it dead or just quiet?” into a question you can wait out.</PrincipleCard>
        </Grid>
        <Subhead>Recall cards</Subhead>
        <Grid cols={3}>
          {CARDS.map((c,i)=>(
            <FlipCard key={i} height={170} front={c.front} back={c.back} flag={c.flag}
              flipped={flipped.includes(i)} onFlip={()=>setFlipped(f=>f.includes(i)?f.filter(x=>x!==i):[...f,i])} />
          ))}
        </Grid>
      </Section>
      <Section id="selftest" eyebrow="06 — Self-test" title="Three questions, no notes"
        lede="Answer all three, then check. The explanation matters more than the score.">
        {QUESTIONS.map((qq,i)=>(
          <MCQ key={i} question={qq.q} options={qq.options} correct={qq.correct} chosen={answers[i]} explanation={qq.explain}
            onChoose={(c)=>setAnswers(a=>{const n=[...a]; n[i]=c; return n;})} />
        ))}
        <ButtonRow>
          <Button disabled={answers.some(a=>a===null)} onClick={()=>{setSubmitted(true); onMastered && onMastered();}}>Check my answers</Button>
        </ButtonRow>
        <ScoreCard show={submitted} score={score} total={QUESTIONS.length} message={msg} />
      </Section>
    </React.Fragment>
  );
}
window.ReviewSection = ReviewSection;
