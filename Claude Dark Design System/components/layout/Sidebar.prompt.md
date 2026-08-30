Fixed left rail for a long interactive note — brand, numbered section list, mastery progress. Use once per page, paired with a content wrapper that has `margin-left: var(--sidebar-w)`.

```jsx
<Sidebar brand={"Raft\nInteractive Notes"} items={[{id:'hook',label:'01 · The goal'},{id:'rsm',label:'02 · Architecture'}]} done={['hook']} current="rsm" />
```

Sections already mastered turn terracotta with a 2px left border. Below 900px the source collapses this to a horizontal scrolling bar and hides the progress block.
