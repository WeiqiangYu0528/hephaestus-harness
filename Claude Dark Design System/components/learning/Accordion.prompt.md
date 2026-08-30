Holds "what happens if X crashes" cases so the page stays skimmable. Titles read as the failure, bodies as the recovery, usually an ordered list.

```jsx
<Accordion items={[{id:'primary',title:'The primary crashes mid-write',body:<ol><li>Lease expires.</li><li>Coordinator promotes a replica.</li></ol>}]} openIds={open} onToggle={toggle} />
```
