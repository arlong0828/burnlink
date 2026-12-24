import type { Session } from './api'

// Browsers report no or differing types for some of these, so the extension decides.
// The server verifies the real content later.
const types: Record<string, string> = {
  jpg: 'image/jpeg', jpeg: 'image/jpeg', png: 'image/png', webp: 'image/webp',
  mp4: 'video/mp4', mov: 'video/quicktime', webm: 'video/webm',
}
export const accept = Object.keys(types).map((extension) => `.${extension}`).join(',')

type Limits = Pick<Session, 'image_max_bytes' | 'video_max_bytes'>

/** Returns the type to declare, or the error code the server would answer with. */
export function checkFile(file: { name: string, size: number }, limits: Limits):
  { mime: string } | { error: string } {
  const dot = file.name.lastIndexOf('.')
  const mime = dot < 0 ? undefined : types[file.name.slice(dot + 1).toLowerCase()]
  if (!mime) return { error: 'unsupported_type' }
  if (file.size === 0) return { error: 'empty_file' }
  const limit = mime.startsWith('image/') ? limits.image_max_bytes : limits.video_max_bytes
  return file.size > limit ? { error: 'too_large' } : { mime }
}

const HOUR = 3600
export function expiryOptions(maxSeconds: number): { seconds: number, label: string }[] {
  return [
    { seconds: HOUR, label: '1 小時' },
    { seconds: 24 * HOUR, label: '1 天' },
    { seconds: 72 * HOUR, label: '3 天' },
    { seconds: 168 * HOUR, label: '7 天' },
  ].filter((option) => option.seconds <= maxSeconds)
}
