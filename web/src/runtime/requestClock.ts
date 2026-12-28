/** Only the visible request line subscribes. Recompute from wall time after a tab resumes. */
export function subscribeToSeconds(onTick: () => void): () => void {
  const id = setInterval(onTick, 1000);
  return () => clearInterval(id);
}

export function elapsedRequestSeconds(startedAt: number, now = Date.now()): number {
  return Math.max(0, Math.floor((now - startedAt) / 1000));
}
