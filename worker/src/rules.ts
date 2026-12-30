// Pure decisions, separate from storage and HTTP.
import { ApiError, invalid } from './http'

const TYPES: Record<string, { kind: 'image' | 'video', extensions: string[] }> = {
  'image/jpeg': { kind: 'image', extensions: ['jpg', 'jpeg'] },
  'image/png': { kind: 'image', extensions: ['png'] },
  'image/webp': { kind: 'image', extensions: ['webp'] },
  'video/mp4': { kind: 'video', extensions: ['mp4'] },
  'video/quicktime': { kind: 'video', extensions: ['mov'] },
  'video/webm': { kind: 'video', extensions: ['webm'] },
}

export interface UploadLimits { image: number, video: number, retention: number }

export function checkUpload(
  input: { filename: string, mime: string, bytes: number, seconds: number }, limits: UploadLimits,
): 'image' | 'video' {
  if (input.filename.length > 255) throw invalid('invalid_filename')
  const type = Object.hasOwn(TYPES, input.mime) ? TYPES[input.mime] : undefined
  const dot = input.filename.lastIndexOf('.')
  if (!type || dot < 0 || !type.extensions.includes(input.filename.slice(dot + 1).toLowerCase())) {
    throw new ApiError(415, 'unsupported_type')
  }
  if (input.bytes === 0) throw invalid('empty_file')
  if (input.bytes > limits[type.kind]) throw new ApiError(413, 'too_large')
  if (input.seconds < 60 || input.seconds > limits.retention) throw invalid('invalid_expiry')
  return type.kind
}

/** Burning is only defined for a single viewer, so it always implies one view. */
export function viewLimit(maxViews: number | null, burn: number | null): number | null {
  if (maxViews !== null && (maxViews < 1 || maxViews > 1_000_000)) throw invalid('invalid_max_views')
  if (burn === null) return maxViews
  if (![3, 5, 10, 15].includes(burn)) throw invalid('invalid_burn')
  if ((maxViews ?? 1) !== 1) throw invalid('invalid_max_views')
  return 1
}

/** Passwords are used exactly as typed, including surrounding spaces. */
export function checkPassword(password: string): void {
  const characters = [...password].length
  if (characters < 8 || characters > 128) throw invalid('invalid_password')
}

export const validKey = (key: string) => /^[\x21-\x7e]{16,128}$/.test(key)

export type Selection = { first: number, last: number, partial: boolean } | 'unsatisfiable'

/**
 * Malformed headers are ignored as the standard demands. Several ranges are refused, because
 * answering them multiplies work. A range is capped at `limit`; clients ask for the next one.
 */
export function selectRange(header: string | null, length: number, limit: number): Selection {
  const full = { first: 0, last: length - 1, partial: false }
  const value = header?.trim()
  if (!value?.startsWith('bytes=')) return full
  if (value.includes(',')) return 'unsatisfiable'
  const match = /^bytes=(\d*)-(\d*)$/.exec(value)
  if (!match || (!match[1] && !match[2])) return full
  let first: number
  let last = Infinity
  if (!match[1]) {
    if (Number(match[2]) === 0) return 'unsatisfiable'
    first = Math.max(0, length - Number(match[2]))
  } else {
    first = Number(match[1])
    if (match[2]) last = Number(match[2])
    if (last < first) return full
  }
  if (first >= length) return 'unsatisfiable'
  return { first, last: Math.min(last, length - 1, first + limit - 1), partial: true }
}

/** The part of an address that identifies a client. IPv6 clients control a whole /64. */
export function network(address: string): string {
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(address)
  if (mapped) return mapped[1]!
  if (!address.includes(':')) return address
  const [head = '', tail] = address.toLowerCase().split('::')
  const left = head ? head.split(':') : []
  const right = tail ? tail.split(':') : []
  const zeros = tail === undefined ? 0 : Math.max(0, 8 - left.length - right.length)
  return [...left, ...Array<string>(zeros).fill('0'), ...right].slice(0, 4)
    .map((group) => group.replace(/^0+(?=.)/, '')).join(':')
}

/** Where links point to. Local and workers.dev addresses have no other subdomain to offer. */
export function shareOrigin(url: string, subdomain: string): string {
  const { origin, protocol, hostname } = new URL(url)
  const labels = hostname.split('.')
  if (!subdomain || labels.length < 3 || hostname.endsWith('.workers.dev') || /^[\d.]+$/.test(hostname)) return origin
  return `${protocol}//${[subdomain, ...labels.slice(1)].join('.')}`
}

/** The kind of device only. The full browser identification is not kept. */
export function device(userAgent: string): string {
  const known: [RegExp, string][] = [
    [/iPhone/, 'iPhone'], [/iPad/, 'iPad'], [/Android/, 'Android'], [/Windows/, 'Windows'], [/Macintosh/, 'Mac'], [/CrOS/, 'Chromebook'], [/Linux/, 'Linux'],
  ]
  return known.find(([pattern]) => pattern.test(userAgent))?.[1] ?? '其他裝置'
}
