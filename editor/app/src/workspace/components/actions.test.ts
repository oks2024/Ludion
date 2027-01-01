import { describe, expect, it } from 'vitest'
import { planAdd, planAddCollider, planRemove } from './actions.ts'
import { isRefusal, type Plan, type Planned } from './plan.ts'
import { context, id, object } from './testScene.ts'

const plan = (p: Planned): Plan => {
  if (isRefusal(p)) throw new Error(p.refused)
  return p
}
const refused = (p: Planned): string => (isRefusal(p) ? p.refused : '')
const added = (p: Plan) => p.ops.map((o) => (o.op === 'set' ? o.component : o.op))

describe('adding a component', () => {
  it('names the step and adds what it needs first', () => {
    const p = plan(planAdd(context([object(1, {}, 'crate-1')]), 'PatrolFollower', [id(1)], { choices: { '/route': 'r' } }))
    expect(p.label).toBe('Add Patrol to crate-1')
    expect(added(p)).toEqual(['Transform', 'NavAgent', 'PatrolFollower'])
  })

  it('asks for a file before adding', () => {
    expect(refused(planAdd(context([object(1, {})]), 'AudioEmitter', [id(1)]))).toBe('Choose the sound to play.')
  })

  it('turns physics on for a solid collider only when it is missing', () => {
    const objects = [object(1, { Mesh: {} })]
    expect(plan(planAddCollider(context(objects, { physics: false }), [id(1)])).settings).toEqual({
      physics: { space: 'free' },
    })
    expect(plan(planAddCollider(context(objects), [id(1)])).settings).toBeUndefined()
    expect(refused(planAddCollider(context(objects, { physics: false, generatedFrom: 'm.map' }), [id(1)]))).toContain('m.map')
    expect(refused(planAddCollider(context(objects, { physics: false, base: 'b.yaml' }), [id(1)]))).toContain('b.yaml')
  })

  it('refuses a collider beside a character motor, and a second of the same', () => {
    const ctx = context([object(1, { CharacterMotor: {} }), object(2, { Collider: {} })])
    expect(refused(planAddCollider(ctx, [id(1)]))).toContain('cannot have both')
    expect(refused(planAddCollider(ctx, [id(2)]))).toContain('already has')
    expect(refused(planAddCollider(ctx, []))).toBe('Select an object first.')
  })

  it('says what has to be there first', () => {
    expect(refused(planAdd(context([object(1, {})]), 'MotorLean', [id(1)]))).toContain('Thrust motor')
  })

  it('covers several objects in one plan and leaves those that have it', () => {
    const ctx = context([object(1, { Fade: {} }), object(2, {}), object(3, {})])
    const p = plan(planAdd(ctx, 'Fade', [id(1), id(2), id(3)]))
    expect(p.label).toBe('Add Fade to 2 objects')
    expect(p.ops).toHaveLength(2)
    expect(p.notes[0]).toContain('already had')
  })

  it('warns what stops working on removal', () => {
    const p = plan(planRemove(context([object(1, { Camera: {}, CameraRig: {} })]), 'Camera', [id(1)]))
    expect(p.ops).toEqual([{ op: 'remove', entity: id(1), component: 'Camera' }])
    expect(p.notes[0]).toBe('"Camera rig" will not work without it.')
  })

  it('never sends settings over physics it has not read', () => {
    const p = plan(planAddCollider(context([object(1, { Mesh: {} })], { physics: 'unknown', generatedFrom: 'm' }), [id(1)]))
    expect(p.settings).toBeUndefined()
    expect(p.notes.slice(1)).toEqual(['Check that physics is on for this scene in the World tab, or this will not work.'])
  })

  it('makes a solid collider on a child kinematic', () => {
    const ctx = context([object(1, {}), object(2, { Parent: id(1), Mesh: {} })])
    const op = plan(planAddCollider(ctx, [id(2)])).ops.at(-1)!
    expect(op).toMatchObject({ component: 'Collider', value: { body: 'kinematic' } })
  })
})
