Opens a page by making scale visceral. Pair with a big mono counter and an EventLog naming each failure as it happens.

```jsx
<StatusGrid count={160} cols={16} failed={dead} />
<EventLog lines={log.map(l=><><b style={{color:'var(--state-bad)'}}>{l.node}</b> {l.what}</>)} />
```
