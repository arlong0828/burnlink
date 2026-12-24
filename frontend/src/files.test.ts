import { expect, test } from 'vitest'
import { checkFile, expiryOptions } from './files'
import { errorMessage, formatBytes } from './messages'
import { ApiError } from './api'

const limits = { image_max_bytes: 20, video_max_bytes: 100 }

test.each([
  ['photo.JPG', 20, { mime: 'image/jpeg' }],
  ['clip.mov', 100, { mime: 'video/quicktime' }],
  ['photo.png', 21, { error: 'too_large' }],
  ['clip.mp4', 101, { error: 'too_large' }],
  ['photo.png', 0, { error: 'empty_file' }],
  ['page.svg', 1, { error: 'unsupported_type' }],
  ['photo.png.exe', 1, { error: 'unsupported_type' }],
  ['png', 1, { error: 'unsupported_type' }],
])('checks %s with %i bytes', (name, size, expected) => {
  expect(checkFile({ name, size }, limits)).toEqual(expected)
})

test('offers only expiries the server accepts', () => {
  expect(expiryOptions(86_400).map((option) => option.seconds)).toEqual([3600, 86_400])
})

test('never shows raw codes to people', () => {
  expect(errorMessage(new ApiError('something_new'))).toBe('發生未預期的問題，請再試一次。')
  expect(errorMessage(new Error('secret detail'))).not.toContain('secret')
})

test('formats sizes', () => {
  expect([999, 1500, 20_000_000].map(formatBytes)).toEqual(['999 B', '2 KB', '20 MB'])
})
