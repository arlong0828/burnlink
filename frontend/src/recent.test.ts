import { expect, test } from 'vitest'
import { current, type Recent } from './recent'
import { placeName } from './messages'

test('forgets uploads a day after they ended', () => {
  const entry = (media_expires_at: string) => ({ media_expires_at }) as Recent
  const now = Date.parse('2026-01-03T00:00:00Z')
  expect(current([entry('2026-01-02T00:00:01Z'), entry('2026-01-01T23:59:59Z'), entry('broken')], now)).toHaveLength(1)
  expect(current(Array.from({ length: 30 }, () => entry('2026-02-01T00:00:00Z')), now)).toHaveLength(20)
})

test('names places in Chinese and admits what is unknown', () => {
  expect(placeName('TW', 'Taichung')).toBe('台灣 Taichung')
  expect(placeName('JP', '')).toBe('日本')
  for (const country of ['', 'XX', 'T1']) expect(placeName(country, '')).toBe('位置不明')
})
