import type { Command } from '@ludion/protocol'
import { describe, expect, it } from 'vitest'
import { ProtocolError, type ProtocolClient } from '../../protocol/client.ts'
import { queryWithAnimation } from './readAnimation.ts'

const ask = { include: ['Name'], entities: [{ index: 1, generation: 0 }] }

const unknownField = () =>
  new ProtocolError({
    code: 'L3001',
    message: '`params` do not match method `query.entities`: unknown field `animation`, expected one of `filter`',
    path: '/params',
  })

function fake(answer: (params: Record<string, unknown>) => void) {
  const sent: Record<string, unknown>[] = []
  const client = {
    async callFull(command: Command) {
      const params = (command as unknown as { params: Record<string, unknown> }).params
      sent.push(params)
      answer(params)
      return { body: { kind: 'query_result', entities: [{ entity: ask.entities[0] }] }, frame: 7, gameFrame: 6 }
    },
  } as unknown as Pick<ProtocolClient, 'callFull'>
  return { client, sent }
}

describe('queryWithAnimation', () => {
  it('asks for the animation and passes the stamps on', async () => {
    const { client, sent } = fake(() => {})
    const found = await queryWithAnimation(client, ask)
    expect(sent).toMatchObject([{ animation: true, world: true, include: ['Name'] }])
    expect(found).toMatchObject({ frame: 7, gameFrame: 6, animationKnown: true })
    expect(found.matches[0]!.components).toEqual({})
  })

  it('asks again without it on an engine that does not know the field, and remembers', async () => {
    const { client, sent } = fake((params) => {
      if ('animation' in params) throw unknownField()
    })
    expect((await queryWithAnimation(client, ask)).animationKnown).toBe(false)
    expect((await queryWithAnimation(client, ask)).animationKnown).toBe(false)
    expect(sent.map((params) => 'animation' in params)).toEqual([true, false, false])
  })

  it('throws any other refusal', async () => {
    const other = new ProtocolError({ code: 'L3001', message: 'unknown field `world`', path: '/params' })
    const { client, sent } = fake(() => {
      throw other
    })
    await expect(queryWithAnimation(client, ask)).rejects.toBe(other)
    expect(sent).toHaveLength(1)
  })
})
