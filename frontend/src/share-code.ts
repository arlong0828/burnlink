/** Accepts a complete share address or the bare code. */
export function shareCode(input: string): string | undefined {
  return /(?:^|\/s\/)([\w-]{22})(?:[/?#].*)?$/.exec(input.trim())?.[1]
}
