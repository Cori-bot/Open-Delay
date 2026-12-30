const modifierOrder = ['Ctrl', 'Alt', 'Shift', 'Meta'] as const;
type Modifier = typeof modifierOrder[number];

/** Canonicalizes stored shortcut spellings for immediate duplicate detection. */
export function canonicalHotkey(binding: string): string {
  const parts = binding.split('+').map(part => part.trim()).filter(Boolean);
  const modifiers = new Set<Modifier>();
  let key = '';
  for (const part of parts) {
    const lower = part.toLowerCase();
    const modifier: Modifier | undefined = lower === 'ctrl' || lower === 'control' ? 'Ctrl'
      : lower === 'alt' || lower === 'option' ? 'Alt'
        : lower === 'shift' ? 'Shift'
          : lower === 'meta' || lower === 'win' || lower === 'cmd' || lower === 'command' ? 'Meta' : undefined;
    if (modifier) modifiers.add(modifier);
    else key = part.toUpperCase();
  }
  return [...modifierOrder.filter(modifier => modifiers.has(modifier)), key].filter(Boolean).join('+');
}

export function isAllowedHotkey(key: string, modified: boolean): boolean {
  return modified || /^F(1[3-9]|2[0-4])$/.test(key);
}
