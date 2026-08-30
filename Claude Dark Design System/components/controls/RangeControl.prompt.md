Sliders always index into a discrete scale (powers of two, replica counts) rather than a continuous range, and always feed a StatCard readout below.

```jsx
<RangeControl min={0} max={8} value={i} ticks={['1 MB','2','4','8','16','32','64 MB','128','256 MB']} onChange={setI} />
```
