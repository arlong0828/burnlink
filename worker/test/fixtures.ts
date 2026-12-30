export const bytes = (...parts: (string | number[] | Uint8Array)[]): Uint8Array<ArrayBuffer> =>
  Uint8Array.from(parts.flatMap((part) =>
    typeof part === 'string' ? [...part].map((character) => character.charCodeAt(0)) : [...part]))
const u16 = (value: number) => [value >> 8, value & 255]
const u32 = (value: number) => [value >>> 24, (value >>> 16) & 255, (value >>> 8) & 255, value & 255]

export const PNG = Uint8Array.from(atob(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='), (c) => c.charCodeAt(0))
export const chunk = (type: string, body: string) => bytes(u32(body.length), type, body, [0, 0, 0, 0])
export const PNG_WITH_TEXT = bytes(PNG.slice(0, 33), chunk('tEXt', 'SECRET'), chunk('eXIf', 'SECRET'), PNG.slice(33), 'SECRET')

const segment = (marker: number, body: Uint8Array) => bytes([0xff, marker], u16(body.length + 2), body)
export const jpeg = (orientation: number) => bytes([0xff, 0xd8],
  segment(0xe0, bytes('JFIF\0', [1, 1, 0, 0, 1, 0, 1, 0, 0])),
  segment(0xe1, bytes('Exif\0\0II', [42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0, 0, 0, 0, 0], 'SECRET')),
  segment(0xe1, bytes('http://ns.adobe.com/xap/1.0/\0SECRET')),
  segment(0xe2, bytes('MPF\0SECRET')), segment(0xe2, bytes('ICC_PROFILE\0', [1, 1], 'profile')), segment(0xfe, bytes('SECRET')),
  segment(0xc0, bytes([8], u16(20), u16(30), [1, 1, 0x11, 0])), segment(0xda, bytes([1, 1, 0, 0, 63, 0])),
  [1, 0xff, 0, 2, 0xff, 0xd0, 3], [0xff, 0xd9], 'SECRET')

const riff = (type: string, body: Uint8Array) => {
  const size = new Uint8Array(4)
  new DataView(size.buffer).setUint32(0, body.length, true)
  return bytes(type, size, body, body.length % 2 ? [0] : [])
}
const webpBody = bytes('WEBP', riff('VP8X', bytes([0x0c, 0, 0, 0, 29, 0, 0, 19, 0, 0])), riff('VP8L', bytes([0x2f, 1, 2, 3, 4])),
  riff('EXIF', bytes('SECRET')), riff('XMP ', bytes('SECRET!')))
export const WEBP = riff('RIFF', webpBody)

export const box = (type: string, ...body: Uint8Array[]): Uint8Array<ArrayBuffer> => bytes(u32(8 + body.reduce((sum, part) => sum + part.length, 0)), type, ...body)
const track = (handler: string) => box('trak', box('tkhd', bytes('track')), box('udta', bytes('SECRET')),
  box('mdia', box('hdlr', bytes([0, 0, 0, 0, 0, 0, 0, 0], handler, handler === 'meta' ? 'SECRET' : ''))))
export const MP4 = bytes(box('ftyp', bytes('isom')), box('uuid', bytes('SECRET')), box('mdat', bytes('m'.repeat(200_000))),
  box('moov', box('mvhd', bytes('header')), track('vide'), track('meta'), box('udta', bytes('SECRET')), box('meta', bytes('SECRET'))))
