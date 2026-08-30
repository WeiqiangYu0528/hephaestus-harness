Active-recall cards, laid out in a 2- or 3-column Grid. Fronts are questions in serif; backs are short answers in muted sans.

```jsx
<Grid cols={3}>
  <FlipCard front="Why 64 MB chunks?" back="Keeps master metadata in RAM and cuts client round trips." flag="Gotcha" flipped={f===0} onFlip={()=>setF(0)} />
</Grid>
```
