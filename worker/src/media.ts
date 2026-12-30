// Checks the real content of uploads and removes metadata such as the place a photo was taken.
// Nothing is decoded: this is no virus scan and no protection against broken decoders.

export class InvalidMedia extends Error {}

export interface CleanImage { bytes: Uint8Array, width: number, height: number }

const MAX_DIMENSION = 12_000
const MAX_PIXELS = 40_000_000
const MAX_MOOV_BYTES = 24_000_000

const view = (bytes: Uint8Array) => new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
const text = (bytes: Uint8Array, start: number, length: number) =>
  String.fromCharCode(...bytes.subarray(start, start + length))

function concat(parts: Uint8Array[]): Uint8Array {
  const result = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0))
  let offset = 0
  for (const part of parts) {
    result.set(part, offset)
    offset += part.length
  }
  return result
}

export function cleanImage(bytes: Uint8Array, mime: string): CleanImage {
  let image: CleanImage
  try {
    image = mime === 'image/jpeg' ? jpeg(bytes) : mime === 'image/png' ? png(bytes) : webp(bytes)
  } catch (error) {
    // Reading behind the end means that the file is truncated or lies about its lengths.
    throw error instanceof RangeError ? new InvalidMedia() : error
  }
  const { width, height } = image
  if (!width || !height || width > MAX_DIMENSION || height > MAX_DIMENSION || width * height > MAX_PIXELS) {
    throw new InvalidMedia()
  }
  return image
}

function jpeg(bytes: Uint8Array): CleanImage {
  const data = view(bytes)
  if (data.getUint16(0) !== 0xffd8) throw new InvalidMedia()
  const parts: Uint8Array[] = []
  let [width, height, orientation, scans] = [0, 0, 1, 0]
  let at = 2
  // A missing end marker is common and harmless; everything behind it is dropped.
  while (at + 1 < bytes.length) {
    if (bytes[at] !== 0xff) throw new InvalidMedia()
    const marker = bytes[at + 1]!
    if (marker === 0xff) { at += 1; continue }
    if (marker === 0xd9) break
    if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) { at += 2; continue }
    const end = at + 2 + data.getUint16(at + 2)
    if (end < at + 4 || end > bytes.length) throw new InvalidMedia()
    if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
      height = data.getUint16(at + 5)
      width = data.getUint16(at + 7)
    }
    if (marker === 0xe1 && text(bytes, at + 4, 6) === 'Exif\0\0') {
      orientation = exifOrientation(bytes.subarray(at + 10, end))
    }
    const application = marker >= 0xe0 && marker <= 0xef
    const needed = application
      ? (marker === 0xe0 && text(bytes, at + 4, 5) === 'JFIF\0')
        || (marker === 0xe2 && text(bytes, at + 4, 12) === 'ICC_PROFILE\0')
        || (marker === 0xee && text(bytes, at + 4, 5) === 'Adobe')
      : marker !== 0xfe
    if (needed) parts.push(bytes.subarray(at, end))
    at = end
    if (marker === 0xda) {
      scans += 1
      // Compressed data runs until a marker that is neither stuffing nor a restart.
      while (at < bytes.length && !(bytes[at] === 0xff && at + 1 < bytes.length
        && bytes[at + 1] !== 0 && !(bytes[at + 1]! >= 0xd0 && bytes[at + 1]! <= 0xd7))) at += 1
      parts.push(bytes.subarray(end, at))
    }
  }
  if (!scans) throw new InvalidMedia()
  // Without its orientation a photo of a phone would lie on its side.
  const turned = orientation > 1 ? [exifWithOrientation(orientation)] : []
  if (orientation >= 5) [width, height] = [height, width]
  return { bytes: concat([Uint8Array.of(0xff, 0xd8), ...turned, ...parts, Uint8Array.of(0xff, 0xd9)]), width, height }
}

function exifOrientation(tiff: Uint8Array): number {
  try {
    const data = view(tiff)
    const little = data.getUint16(0) === 0x4949
    const directory = data.getUint32(4, little)
    const count = data.getUint16(directory, little)
    for (let index = 0; index < count; index += 1) {
      const entry = directory + 2 + index * 12
      if (data.getUint16(entry, little) !== 0x0112) continue
      const value = data.getUint16(entry + 8, little)
      return value >= 1 && value <= 8 ? value : 1
    }
  } catch { /* Damaged metadata is dropped like the rest. */ }
  return 1
}

function exifWithOrientation(value: number): Uint8Array {
  return Uint8Array.of(
    0xff, 0xe1, 0, 34, 0x45, 0x78, 0x69, 0x66, 0, 0, // Exif
    0x4d, 0x4d, 0, 42, 0, 0, 0, 8, // Big-endian TIFF, directory at 8
    0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, value, 0, 0, 0, 0, 0, 0)
}

const PNG_CHUNKS = new Set(['IHDR', 'PLTE', 'IDAT', 'IEND', 'tRNS', 'gAMA', 'cHRM', 'sRGB', 'iCCP', 'cICP',
  'sBIT', 'bKGD', 'pHYs', 'acTL', 'fcTL', 'fdAT', 'mDCV', 'cLLI'])

function png(bytes: Uint8Array): CleanImage {
  const data = view(bytes)
  if (data.getUint32(0) !== 0x89504e47 || data.getUint32(4) !== 0x0d0a1a0a || text(bytes, 12, 4) !== 'IHDR') {
    throw new InvalidMedia()
  }
  const parts = [bytes.subarray(0, 8)]
  let pixels = false
  for (let at = 8; ;) {
    const end = at + 12 + data.getUint32(at)
    if (end > bytes.length) throw new InvalidMedia()
    const type = text(bytes, at + 4, 4)
    if (PNG_CHUNKS.has(type)) parts.push(bytes.subarray(at, end))
    pixels ||= type === 'IDAT'
    if (type === 'IEND') break
    at = end
  }
  if (!pixels) throw new InvalidMedia()
  return { bytes: concat(parts), width: data.getUint32(16), height: data.getUint32(20) }
}

const WEBP_CHUNKS = new Set(['VP8 ', 'VP8L', 'VP8X', 'ALPH', 'ANIM', 'ANMF', 'ICCP'])

function webp(bytes: Uint8Array): CleanImage {
  const data = view(bytes)
  if (text(bytes, 0, 4) !== 'RIFF' || text(bytes, 8, 4) !== 'WEBP') throw new InvalidMedia()
  const fileEnd = Math.min(bytes.length, 8 + data.getUint32(4, true))
  const parts = [bytes.slice(0, 12)]
  let [width, height, pixels] = [0, 0, false]
  for (let at = 12; at + 8 <= fileEnd;) {
    const type = text(bytes, at, 4)
    const size = data.getUint32(at + 4, true)
    const end = at + 8 + size + (size % 2)
    // The padding byte of the last chunk is sometimes missing.
    if (at + 8 + size > fileEnd) throw new InvalidMedia()
    const body = at + 8
    if (WEBP_CHUNKS.has(type)) {
      const chunk = new Uint8Array(end - at)
      chunk.set(bytes.subarray(at, Math.min(end, fileEnd)))
      if (type === 'VP8X') {
        chunk[8]! &= ~0x0c // No longer announces EXIF and XMP.
        width = 1 + (data.getUint32(body + 4, true) & 0xffffff)
        height = 1 + (data.getUint32(body + 6, true) >>> 8)
      } else if (type === 'VP8 ' && !width) {
        width = data.getUint16(body + 6, true) & 0x3fff
        height = data.getUint16(body + 8, true) & 0x3fff
      } else if (type === 'VP8L' && !width) {
        const packed = data.getUint32(body + 1, true)
        width = 1 + (packed & 0x3fff)
        height = 1 + ((packed >>> 14) & 0x3fff)
      }
      pixels ||= ['VP8 ', 'VP8L', 'ANMF'].includes(type)
      parts.push(chunk)
    }
    at = end
  }
  if (!pixels) throw new InvalidMedia()
  const result = concat(parts)
  view(result).setUint32(4, result.length - 8, true)
  return { bytes: result, width, height }
}

/** WebM is stored as it is; its metadata is not removed. */
export function isWebm(start: Uint8Array): boolean {
  return start.length > 4 && view(start).getUint32(0) === 0x1a45dfa3 && text(start, 0, start.length).includes('webm')
}

const METADATA_BOXES = new Set(['udta', 'meta', 'uuid'])
const TOP_LEVEL_BOXES = new Set(['ftyp', 'moov', 'mdat', 'wide', 'free', 'skip', 'pnot'])

/**
 * Copies an MP4 or MOV file and blanks its metadata. The length and every position stay the
 * same, because the index of the file refers to absolute positions.
 */
export async function cleanVideo(
  source: ReadableStream<Uint8Array>, write: (chunk: Uint8Array) => Promise<void>,
): Promise<void> {
  const input = new Input(source)
  let [first, index, content] = [true, false, false]
  try {
    for (;;) {
      const header = await input.take(8)
      if (header.length === 0) break
      if (header.length < 8) throw new InvalidMedia()
      const type = text(header, 4, 4)
      if (first && !TOP_LEVEL_BOXES.has(type)) throw new InvalidMedia()
      first = false
      let size = view(header).getUint32(0)
      let extended: Uint8Array = new Uint8Array()
      if (size === 1) {
        extended = await input.take(8)
        if (extended.length < 8) throw new InvalidMedia()
        size = Number(view(extended).getBigUint64(0))
      }
      // Zero means that the box reaches to the end of the file.
      const rest = size === 0 ? Infinity : size - 8 - extended.length
      if (rest < 0) throw new InvalidMedia()
      const blank = METADATA_BOXES.has(type)
      if (blank) header.set([0x66, 0x72, 0x65, 0x65], 4) // free
      await write(header)
      if (extended.length) await write(extended)
      if (type === 'moov') {
        if (rest > MAX_MOOV_BYTES && rest !== Infinity) throw new InvalidMedia()
        const body = await input.take(Math.min(rest, MAX_MOOV_BYTES))
        if (rest !== Infinity && body.length < rest) throw new InvalidMedia()
        blankMetadata(body)
        await write(body)
        index = true
        continue
      }
      content ||= type === 'mdat'
      for (let left = rest; left > 0;) {
        const chunk = await input.some(left)
        if (!chunk) {
          if (rest !== Infinity) throw new InvalidMedia()
          break
        }
        left -= chunk.length
        await write(blank ? new Uint8Array(chunk.length) : chunk)
      }
    }
  } finally {
    await input.cancel()
  }
  if (!index || !content) throw new InvalidMedia()
}

interface Box { type: string, start: number, body: number, end: number }

function* boxes(bytes: Uint8Array, start: number, end: number): Generator<Box> {
  const data = view(bytes)
  // QuickTime ends some lists with four zero bytes.
  for (let at = start; at + 8 <= end;) {
    let [size, body] = [data.getUint32(at), at + 8]
    if (size === 1 && at + 16 <= end) [size, body] = [Number(data.getBigUint64(at + 8)), at + 16]
    if (size === 0) size = end - at
    if (at + size < body || at + size > end) throw new InvalidMedia()
    yield { type: text(bytes, at + 4, 4), start: at, body, end: at + size }
    at += size
  }
}

function blankMetadata(moov: Uint8Array): void {
  for (const box of boxes(moov, 0, moov.length)) {
    if (METADATA_BOXES.has(box.type)) blankBox(moov, box)
    if (box.type !== 'trak') continue
    if (isMetadataTrack(moov, box)) {
      blankBox(moov, box)
      continue
    }
    for (const child of boxes(moov, box.body, box.end)) {
      if (METADATA_BOXES.has(child.type)) blankBox(moov, child)
    }
  }
}

function blankBox(bytes: Uint8Array, box: Box): void {
  bytes.set([0x66, 0x72, 0x65, 0x65], box.start + 4)
  bytes.fill(0, box.body, box.end)
}

/** Phones record positions over time in a track of their own. */
function isMetadataTrack(bytes: Uint8Array, track: Box): boolean {
  for (const media of boxes(bytes, track.body, track.end)) {
    if (media.type !== 'mdia') continue
    for (const handler of boxes(bytes, media.body, media.end)) {
      if (handler.type === 'hdlr') return text(bytes, handler.body + 8, 4) === 'meta'
    }
  }
  return false
}

class Input {
  private readonly reader: ReadableStreamDefaultReader<Uint8Array>
  private pending: Uint8Array = new Uint8Array()

  constructor(source: ReadableStream<Uint8Array>) {
    this.reader = source.getReader()
  }

  /** The next piece with at most `limit` bytes, or nothing at the end. */
  async some(limit: number): Promise<Uint8Array | undefined> {
    while (!this.pending.length) {
      const { done, value } = await this.reader.read()
      if (done) return undefined
      this.pending = value
    }
    const chunk = this.pending.subarray(0, limit)
    this.pending = this.pending.subarray(chunk.length)
    return chunk
  }

  /** Exactly `length` bytes in memory of their own, fewer only at the end. */
  async take(length: number): Promise<Uint8Array> {
    const parts: Uint8Array[] = []
    for (let left = length; left > 0;) {
      const chunk = await this.some(left)
      if (!chunk) break
      parts.push(chunk)
      left -= chunk.length
    }
    return concat(parts)
  }

  async cancel(): Promise<void> {
    await this.reader.cancel().catch(() => undefined)
  }
}
