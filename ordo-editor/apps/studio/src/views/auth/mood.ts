/** What the bun on the sign-in card may react to. */
export interface Mood {
  field: 'text' | 'password' | null;
  /** How far along the field the typing is, 0 to 1. */
  caret: number;
  /** The password is being shown. */
  revealed: boolean;
  /** Counts refused attempts. */
  refused: number;
  offline: boolean;
  happy: boolean;
}

/** Reads it off the page, so that no order of events can leave it wrong. */
export function readField(active: Element | null): Pick<Mood, 'field' | 'caret' | 'revealed'> {
  // The button that shows a password counts as its field.
  const input = active?.closest('.form-field')?.querySelector('input');
  if (!input) return { field: null, caret: 0, revealed: false };
  const password = !!active!.closest('.has-reveal');
  return {
    field: password ? 'password' : 'text',
    caret: Math.min(1, input.value.length / 26),
    revealed: password && input.type === 'text',
  };
}
