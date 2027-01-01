import type { SessionData } from '../store/session.ts'

/** Paused within Play reads as 'edit' while the world from before Play is still held. */
export const inPlay = (session: Pick<SessionData, 'mode' | 'playHeld'>): boolean =>
  session.mode === 'play' || session.playHeld
