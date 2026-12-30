import { describe, expect, it } from 'vitest'
import { cleanImage, cleanVideo, InvalidMedia, isWebm } from '../src/media'
import { bytes, box, jpeg, MP4, PNG, PNG_WITH_TEXT, WEBP } from './fixtures'

const latin = (value: Uint8Array) => new TextDecoder('latin1').decode(value)

async function video(source: Uint8Array, step: number): Promise<Uint8Array> {
  const parts: Uint8Array[] = []
  let at = 0
  await cleanVideo(new ReadableStream({
    pull(controller) {
      if (at >= source.length) return controller.close()
      controller.enqueue(source.slice(at, at + step))
      at += step
    },
  }), async (chunk) => { parts.push(chunk.slice()) })
  return bytes(...parts)
}

describe('images', () => {
  it('loses metadata and trailing data but keeps the picture', () => {
    const png = cleanImage(PNG_WITH_TEXT, 'image/png')
    expect(png).toMatchObject({ width: 1, height: 1 })
    expect(png.bytes).toEqual(PNG)

    const photo = cleanImage(jpeg(1), 'image/jpeg')
    expect(photo).toMatchObject({ width: 30, height: 20 })
    expect(latin(photo.bytes)).not.toContain('SECRET')
    expect(latin(photo.bytes)).not.toContain('Exif')
    expect(latin(photo.bytes)).toContain('ICC_PROFILE')
    expect([...photo.bytes.slice(-9)]).toEqual([1, 0xff, 0, 2, 0xff, 0xd0, 3, 0xff, 0xd9])

    const webp = cleanImage(WEBP, 'image/webp')
    expect(webp).toMatchObject({ width: 30, height: 20 })
    expect(latin(webp.bytes)).not.toMatch(/SECRET|EXIF|XMP/)
    expect(webp.bytes[20]).toBe(0)
    expect(new DataView(webp.bytes.buffer).getUint32(4, true)).toBe(webp.bytes.length - 8)
  })

  it('keeps the orientation of a photo', () => {
    const photo = cleanImage(jpeg(6), 'image/jpeg')
    expect(photo).toMatchObject({ width: 20, height: 30 })
    expect(latin(photo.bytes)).not.toContain('SECRET')
    // Reading the result again finds the same orientation.
    expect(cleanImage(photo.bytes, 'image/jpeg')).toEqual(photo)
  })

  it('refuses other content, truncated files and huge dimensions', () => {
    const huge = PNG.slice()
    new DataView(huge.buffer).setUint32(16, 12_001)
    for (const [content, mime] of [
      [PNG, 'image/jpeg'], [PNG, 'image/webp'], [WEBP, 'image/png'], [bytes('<script>'), 'image/png'], [bytes([1]), 'image/jpeg'],
      [PNG.slice(0, -20), 'image/png'], [WEBP.slice(0, 40), 'image/webp'], [jpeg(1).slice(0, 60), 'image/jpeg'], [huge, 'image/png'],
    ] as const) expect(() => cleanImage(content, mime)).toThrow(InvalidMedia)
  })
})

describe('videos', () => {
  it('blanks metadata without moving anything, however the data arrives', async () => {
    const small = MP4.length > 200_000 ? 65_537 : 1
    for (const step of [997, small, MP4.length]) {
      const result = await video(MP4, step)
      expect(result.length).toBe(MP4.length)
      expect(latin(result)).not.toMatch(/SECRET|udta|uuid/)
      expect(latin(result).indexOf('moov')).toBe(latin(MP4).indexOf('moov'))
      expect(latin(result)).toContain('vide')
      expect(latin(result)).toContain('m'.repeat(200_000))
    }
  })

  it('refuses other content and damaged files', async () => {
    const lying = MP4.slice()
    new DataView(lying.buffer).setUint32(latin(MP4).indexOf('mvhd') - 4, 0x7fffffff)
    for (const content of [PNG, bytes('<html><body>'), MP4.slice(0, 1000), MP4.slice(0, -5), box('ftyp', bytes('isom')), lying]) {
      await expect(video(content, 4096)).rejects.toThrow(InvalidMedia)
    }
    expect(isWebm(bytes([0x1a, 0x45, 0xdf, 0xa3], '....webm'))).toBe(true)
    expect(isWebm(bytes([0x1a, 0x45, 0xdf, 0xa3], '....matroska'))).toBe(false)
  })
})
