import { expect, it } from 'vitest'
import { checkPassword, checkUpload, network, selectRange, viewLimit, shareOrigin } from '../src/rules'

it('accepts only matching types within the limits', () => {
  const check = (filename: string, mime: string, bytes: number, seconds = 60) =>
    checkUpload({ filename, mime, bytes, seconds }, { image: 20, video: 100, retention: 600 })
  expect(check('a.JPG', 'image/jpeg', 20)).toBe('image')
  expect(check('a.webm', 'video/webm', 100, 600)).toBe('video')
  for (const [filename, mime, bytes, seconds, code] of [
    ['a.svg', 'image/svg+xml', 1, 60, 'unsupported_type'], ['a.html', 'text/html', 1, 60, 'unsupported_type'],
    ['a.png', 'constructor', 1, 60, 'unsupported_type'], ['a.jpg', 'image/png', 1, 60, 'unsupported_type'],
    ['png', 'image/png', 1, 60, 'unsupported_type'], ['a.png', 'image/png', 0, 60, 'empty_file'],
    ['a.png', 'image/png', 21, 60, 'too_large'], ['a.mp4', 'video/mp4', 1, 59, 'invalid_expiry'], ['a.mp4', 'video/mp4', 1, 601, 'invalid_expiry'],
  ] as const) expect(() => check(filename, mime, bytes, seconds)).toThrow(code)
})

it('lets burning imply a single view', () => {
  expect(viewLimit(null, null)).toBe(null)
  expect(viewLimit(1_000_000, null)).toBe(1_000_000)
  for (const seconds of [3, 5, 10, 15]) expect(viewLimit(null, seconds)).toBe(1)
  for (const views of [0, 1_000_001]) expect(() => viewLimit(views, null)).toThrow('invalid_max_views')
  expect(() => viewLimit(2, 3)).toThrow('invalid_max_views')
  expect(() => viewLimit(null, 4)).toThrow('invalid_burn')
})

it('counts characters of passwords', () => {
  for (const password of ['密碼密碼密碼密碼', ' '.repeat(8), '𠮷'.repeat(128)]) checkPassword(password)
  for (const password of ['1234567', 'a'.repeat(129)]) expect(() => checkPassword(password)).toThrow('invalid_password')
})

it('selects single ranges', () => {
  for (const [header, first, last] of [
    ['bytes=0-0', 0, 0], ['bytes=2-5', 2, 5], ['bytes=90-', 90, 99], ['bytes=95-500', 95, 99], ['bytes=-5', 95, 99],
    ['bytes=-500', 0, 49], ['bytes=0-', 0, 49],
  ] as const) expect(selectRange(header, 100, 50)).toEqual({ first, last, partial: true })
  for (const header of ['bytes=100-', 'bytes=99999999999999999999999-', 'bytes=-0', 'bytes=0-1,5-6']) {
    expect(selectRange(header, 100, 50)).toBe('unsatisfiable')
  }
  for (const header of [null, '', 'bytes=5-2', 'bytes=-', 'bytes=a-b', 'bytes=+1-2', 'items=0-1']) {
    expect(selectRange(header, 100, 50)).toEqual({ first: 0, last: 99, partial: false })
  }
})

it('groups addresses by network', () => {
  expect(network('192.0.2.1')).toBe('192.0.2.1')
  expect(network('::ffff:192.0.2.1')).toBe('192.0.2.1')
  expect(network('2001:db8::1')).toBe(network('2001:0db8:0:0:ffff::2'))
  expect(network('2001:db8::1')).not.toBe(network('2001:db8:0:1::1'))
})

it('points links to the short subdomain', () => {
  expect(shareOrigin('https://long-name.example.com/api', 'b')).toBe('https://b.example.com')
  expect(shareOrigin('https://b.example.com/api', 'b')).toBe('https://b.example.com')
  expect(shareOrigin('https://long-name.example.com/api', '')).toBe('https://long-name.example.com')
  for (const own of ['http://localhost:8787', 'http://127.0.0.1:8787', 'https://name.account.workers.dev']) {
    expect(shareOrigin(`${own}/api`, 'b')).toBe(own)
  }
})
