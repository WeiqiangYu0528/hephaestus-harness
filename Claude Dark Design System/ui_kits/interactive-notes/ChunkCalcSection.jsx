const DS_cc = () => window.ClaudeDarkDesignSystem_2f5b4d;
const SIZES = [1,2,4,8,16,32,64,128,256];
const CLUSTERS = {
  A: [['Chunkservers','342'],['Available disk','72 TB'],['Used disk','55 TB'],['Number of files','735 k'],['Number of chunks','992 k'],['Metadata at master','48 MB']],
  B: [['Chunkservers','227'],['Available disk','180 TB'],['Used disk','155 TB'],['Number of files','737 k'],['Number of chunks','1550 k'],['Metadata at master','60 MB']],
};
function ChunkCalcSection({ onMastered }) {
  const { Section, Card, Callout, RangeControl, StatCard, StatRow, StatGrid, Button, ButtonRow, Subhead, BarChart } = DS_cc();
  const [i, setI] = React.useState(6);
  const [cluster, setCluster] = React.useState('A');
  const mb = SIZES[i];
  const chunks = Math.round((16 * 1024 * 1024) / mb);
  const metaMB = (chunks * 64) / (1024 * 1024);
  const heavy = metaMB > 64;
  const note = mb <= 4
    ? 'Far too small: the master’s metadata no longer fits comfortably in RAM, and clients come back to ask about a new chunk constantly.'
    : mb >= 128
      ? 'Large chunks keep metadata tiny, but a small file that lives in one chunk makes its three chunkservers a hotspot.'
      : 'This is close to what GFS actually chose — small enough to fit comfortably in RAM even at huge scale, big enough that clients rarely have to come back and ask.';
  return (
    <Section id="chunks" eyebrow="03 — Capacity story" title="Why 64 MB chunks?"
      lede="“64 megabytes sounds awkwardly large!” is a direct quote from the course FAQ. Drag the slider and watch what chunk size does to the one thing that has to fit entirely in the master’s RAM.">
      <Card>
        <RangeControl min={0} max={8} value={i} onChange={(v)=>{setI(v); onMastered && onMastered();}} ticks={['1 MB','2','4','8','16','32','64 MB','128','256 MB']} />
        <StatRow>
          <StatCard label="Chunk size" value={mb + ' MB'} />
          <StatCard label="Chunks for 16 TB" value={chunks.toLocaleString()} tone={chunks > 4000000 ? 'bad' : 'default'} />
          <StatCard label="Metadata at the master" value={metaMB >= 1024 ? (metaMB/1024).toFixed(1)+' GB' : Math.round(metaMB)+' MB'} tone={heavy ? 'bad' : 'good'} />
        </StatRow>
        <Callout>{note}</Callout>
      </Card>
      <Subhead>What real Google clusters looked like</Subhead>
      <Card>
        <ButtonRow>
          <Button variant="ghost" active={cluster==='A'} onClick={()=>setCluster('A')}>Cluster A (R&amp;D)</Button>
          <Button variant="ghost" active={cluster==='B'} onClick={()=>setCluster('B')}>Cluster B (production)</Button>
        </ButtonRow>
        <StatGrid cols={3}>{CLUSTERS[cluster].map(([l,v])=><StatCard key={l} size="sm" label={l} value={v} />)}</StatGrid>
      </Card>
      <Subhead>Where the time goes</Subhead>
      <BarChart labelWidth={170} rows={[
        {label:'Read, 1 client',value:10,display:'10 MB/s'},
        {label:'Read, 16 clients',value:94,display:'94 MB/s'},
        {label:'Write, 16 clients',value:35,display:'35 MB/s',tone:'bad'},
        {label:'Record append, 16 clients',value:4.8,display:'4.8 MB/s',tone:'bad'},
      ]} />
    </Section>
  );
}
window.ChunkCalcSection = ChunkCalcSection;
