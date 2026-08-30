Drives every click-through walkthrough (read path, write path, RPC sequence). Always pair with a well Card holding the current step's detail text.

```jsx
<StepDots count={6} current={step} seen={seen} onSelect={setStep} />
<Card well>{DETAIL[step] ?? 'Click step 1 to begin.'}</Card>
```
