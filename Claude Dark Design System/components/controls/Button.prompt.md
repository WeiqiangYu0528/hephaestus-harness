Solid = the run/play action ("▶ Simulate a day at Google scale"). Ghost = toggles, alternates, secondary steps. Labels start with a unicode glyph when they control a demo.

```jsx
<ButtonRow>
  <Button onClick={run}>▶ Run naive broadcast</Button>
  <Button variant="ghost" active>✓ Primary–secondary</Button>
  <Button variant="ghost" disabled>▶| Step</Button>
</ButtonRow>
```
