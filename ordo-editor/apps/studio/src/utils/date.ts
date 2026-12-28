/** Date and time in the language of the page, to the minute unless asked for seconds. */
export function formatDateTime(
  iso: string | null | undefined,
  locale: string,
  seconds = false
): string {
  if (!iso) return '—';
  return new Date(iso).toLocaleString(locale, {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: seconds ? '2-digit' : undefined,
    hour12: false,
  });
}

export function formatElapsed(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(s / 3600);
  const minutes = Math.floor((s % 3600) / 60);
  return [hours && `${hours}h`, (hours || minutes) && `${minutes}m`, `${s % 60}s`]
    .filter(Boolean)
    .join(' ');
}
