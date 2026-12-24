import { expect, test } from 'vitest'
import { endsAt, formatRemaining } from './countdown'

test('uses only the distance between server times', () => {
  const view = { server_now: '2001-01-01T00:00:00.500000Z', expires_at: '2001-01-01T00:00:03.500000Z' }
  expect(endsAt(view, 1000)).toBe(4000)
})

test('formats the remaining time', () => {
  expect([-5, 1, 2001, 60_000, 299_001].map(formatRemaining)).toEqual(['0 秒', '1 秒', '3 秒', '1 分 00 秒', '5 分 00 秒'])
})
