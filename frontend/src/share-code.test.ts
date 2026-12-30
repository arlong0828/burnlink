import { expect, test } from 'vitest'
import { shareCode } from './share-code'

const code = 'abcdefghijklmnopqrst_-'

test.each([
  [code, code],
  [` https://share.test/s/${code} `, code],
  [`https://share.test/s/${code}?from=x`, code],
  ['https://share.test/s/aB3dE5gH', 'aB3dE5gH'],
  ['aB3dE5gH', 'aB3dE5gH'],
  ['https://share.test/aB3dE5', 'aB3dE5'],
  ['share.test/aB3dE5', 'aB3dE5'],
  ['aB3dE5', 'aB3dE5'],
  ['aB3dE5gHi', undefined],
  ['https://share.test/', undefined],
  [`${code}x`, undefined],
  ['', undefined],
])('reads the code from %j', (input, expected) => {
  expect(shareCode(input)).toBe(expected)
})
