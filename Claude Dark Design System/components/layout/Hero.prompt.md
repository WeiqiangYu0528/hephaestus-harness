The top of every note page: kicker, serif headline (max 26ch), lede, and a provenance line. Use exactly one per page.

```jsx
<Hero kicker="Interactive companion · Lecture 5" title="Raft, from first principles"
  subs={["Replication buys you availability — until the machine in charge stops answering."]}
  sources={<>Sourced from <code className="inline">l-raft.txt</code> and the extended Raft paper.</>} />
```

Pass a Callout as children for the "How to use this page" block.
