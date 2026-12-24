import { expect, test } from 'vitest'
import { ApiError } from '../api'
import { adminError, mediaState, urgent } from './text'

test('removed media is never shown as public', () => {
  expect(mediaState({ status: 'ready', deletion_status: 'active' })).toBe('已公開')
  expect(mediaState({ status: 'ready', deletion_status: 'delete_pending' })).toBe('已下架，等待刪除')
})

test('explains refusals and hides unknown details', () => {
  expect(adminError(new ApiError('deletion_started'))).toContain('無法保證完整保全')
  expect(adminError(new ApiError('rate_limited'))).toContain('次數過多')
  expect(adminError(new Error('secret'))).not.toContain('secret')
})

test('marks severe harm as urgent', () => {
  expect(['child_safety', 'nonconsensual', 'copyright'].map(urgent)).toEqual([true, true, false])
})
