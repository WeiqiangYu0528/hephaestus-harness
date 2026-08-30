The message-passing figure. Drive it from StepDots: each step sets which node is hot and moves the packet dot to 0 or 100. A dropped message turns the dot red and stops it mid-lane.

```jsx
<SeqDiagram laneWidth={46}
  columns={[[<NodeBox label="Master" state={s===0?'hot':'idle'} />],[<NodeBox label="Client" />],[<NodeBox label="Chunkserver" />]]}
  packets={[{show:s===1,pos:100},{show:s>=4,pos:100}]} />
```
