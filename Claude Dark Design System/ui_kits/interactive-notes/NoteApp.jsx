const DS_app = () => window.ClaudeDarkDesignSystem_2f5b4d;
const NAV = [
  {id:'hook', label:'01 · Why a new FS?'},
  {id:'architecture', label:'02 · Read path'},
  {id:'chunks', label:'03 · Chunk size'},
  {id:'failures', label:'04 · Leases & crashes'},
  {id:'principles', label:'05 · Principles'},
  {id:'selftest', label:'06 · Self-test'},
];
function NoteApp() {
  const { Sidebar, Hero, Shell, Footer, Callout, Toast } = DS_app();
  const [done, setDone] = React.useState([]);
  const [current, setCurrent] = React.useState('hook');
  const master = (id) => setDone(d => d.includes(id) ? d : [...d, id]);
  return (
    <React.Fragment>
      <Sidebar brand={"GFS\nInteractive Notes"} items={NAV} done={done} current={current} onNavigate={(id)=>setCurrent(id)} />
      <div style={{marginLeft:'var(--sidebar-w)'}}>
        <Hero kicker="Interactive companion · Lecture 3" title="The Google File System, from first principles"
          subs={['A failure simulator, a read path you click through step by step, and a chunk-size calculator that turns “64 MB sounds awkward” into real master-RAM math. Built to be played with, not read.']}
          sources={<>Sourced from <code className="inline">l-gfs.txt</code>, <code className="inline">gfs-faq.txt</code>, and Ghemawat, Gobioff &amp; Leung, <i>The Google File System</i> (SOSP ’03).</>}>
          <Callout style={{maxWidth:'40rem'}}><b>How to use this page:</b> read top to bottom — each section assumes only the ones before it. Nothing auto-plays: ▶ runs a simulation, the numbered dots step a walkthrough one beat at a time.</Callout>
        </Hero>
        <Shell style={{display:'block'}}>
          <window.HookSection onMastered={()=>master('hook')} />
          <window.ReadPathSection onMastered={()=>master('architecture')} />
          <window.ChunkCalcSection onMastered={()=>master('chunks')} />
          <window.ReviewSection onMastered={()=>{master('failures'); master('principles'); master('selftest');}} />
          <Footer>Built from <code className="inline">l-gfs.txt</code>, <code className="inline">gfs-faq.txt</code>, and the GFS paper (SOSP ’03). Part of an interactive companion series alongside the MapReduce and Threads &amp; RPC notes.</Footer>
        </Shell>
      </div>
      <Toast show={done.length >= NAV.length}>All sections mastered — nice work.</Toast>
    </React.Fragment>
  );
}
window.NoteApp = NoteApp;
