interface BookEvent {
  bookId: string
  seriesId: string
  libraryId: string
}

interface LibraryEvent { libraryId: string }

/** QUEUED 排队，DISCOVERING 在数文件（total 未知），PROCESSING 逐本处理。 */
export interface LibraryScan { phase: 'QUEUED' | 'DISCOVERING' | 'PROCESSING'; done: number; total: number | null }

export interface ServerEvents {
  BookAdded: BookEvent
  BookDeleted: BookEvent
  BookChanged: BookEvent
  LibraryAdded: LibraryEvent
  LibraryChanged: LibraryEvent
  LibraryDeleted: LibraryEvent
  TaskQueueStatus: { count: number; countByType: Record<string, number> }
  LibraryScanProgress: { libraryId: string; progress: LibraryScan | null }
  NovelBooksUpdated: { books: Array<{ bookId: string; title: string; newChapters: number; unreadNewChapters: number; latestChapterTitle: string | null }>; totalNewChapters: number }
  NovelVerificationRequired: { requestId: string; sourceUrl: string; sourceDomain: string; imageUrl: string; imageDataUrl: string; createdAt: string; expiresAt: string }
  NovelSourceTestProgress: { running: boolean; total: number; completed: number; passed: number; failed: number; currentSourceName: string | null }
}

type EventHandlers = { [Name in keyof ServerEvents]?: (event: ServerEvents[Name]) => void }

export function subscribeEvents(
  handlers: EventHandlers,
  onConnection?: (state: 'open' | 'reconnecting') => void,
) {
  let source: EventSource
  let retry: ReturnType<typeof setTimeout> | undefined

  function connect() {
    source = new EventSource('/sse/v1/events', { withCredentials: true })
    for (const name of Object.keys(handlers) as (keyof ServerEvents)[]) {
      source.addEventListener(name, (event: MessageEvent<string>) => {
        // The existing SSE endpoint serializes each named event as JSON.
        const handle = handlers[name] as (data: ServerEvents[keyof ServerEvents]) => void
        let data: ServerEvents[keyof ServerEvents]
        try { data = JSON.parse(event.data) } catch { return }
        handle(data)
      })
    }
    source.onopen = () => onConnection?.('open')
    source.onerror = () => {
      onConnection?.('reconnecting')
      // Native EventSource retries network interruptions. Recreate it when
      // an HTTP error has closed the connection permanently.
      if (source.readyState === EventSource.CLOSED) retry = setTimeout(connect, 3000)
    }
  }

  connect()
  return () => {
    clearTimeout(retry)
    source.close()
  }
}
