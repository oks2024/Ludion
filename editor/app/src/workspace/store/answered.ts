// A call inside an edit must end, answered or not: the edit lock is held until it does.

import type { Command, ResponseBody } from '@ludion/protocol'
import { ProtocolClientError, type ProtocolClient } from '../../protocol/client'
import { sessionStore } from './session.ts'
import { watch } from './watch.ts'

export const ANSWER_LIMIT_MS = 10_000

const NO_ANSWER = 'The game did not answer. Check that it is still running, then try again.'

/** The answer, unless it does not come in time or the client is given up first. */
export function answered(client: ProtocolClient, command: Command): Promise<ResponseBody> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => fail(new Error(NO_ANSWER)), ANSWER_LIMIT_MS)
    const unwatch = watch(sessionStore, (state) => {
      if (state.client !== client) fail(new ProtocolClientError('The connection was lost.'))
    })
    const end = () => {
      clearTimeout(timer)
      unwatch()
    }
    const fail = (error: unknown) => {
      end()
      reject(error)
    }
    client.call(command).then((body) => {
      end()
      resolve(body)
    }, fail)
  })
}
