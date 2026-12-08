import { ApiError } from '../api/client'
import { checkNovelSwap, openNovelSwapCandidatesStream } from '../api/novel'
import {
  createNovelSwapCheck,
  createNovelSwapStream,
  type NovelSwapCheckController,
} from './novel-swap-check'

export {
  createNovelSwapCheck,
  createNovelSwapStream,
  type NovelSwapCheckController,
  type NovelSwapCheckDeps,
  type NovelSwapStreamDeps,
} from './novel-swap-check'

export function useNovelSwapCheck() {
  return createNovelSwapCheck({
    checkNovelSwap,
    getConflictMessage: err =>
      err instanceof ApiError && err.status === 409 ? err.serverMessage : null,
  })
}

export function useNovelSwapStream(
  swapCheck: NovelSwapCheckController,
  options?: { isSwapping?: () => boolean; onError?: (message: string) => void },
) {
  return createNovelSwapStream({
    openStream: openNovelSwapCandidatesStream,
    swapCheck,
    isSwapping: options?.isSwapping,
    onError: options?.onError,
  })
}
