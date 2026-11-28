import type { Preferences } from './types';
import { rebasePreferences } from './engineLogic';

/** Keep edits made during a save while accepting the engine's saved values. */
export function mergeSavedPreferences(current: Preferences | null, submitted: Preferences, saved: Preferences, editedDuringSave: boolean): Preferences | null {
  if (!current) return current;
  if (!editedDuringSave) return saved;
  return rebasePreferences(submitted, current, saved);
}
