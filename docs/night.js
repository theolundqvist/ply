const header = document.querySelector('header')
const sky = header.querySelector('.sky')
const lake = sky.querySelector('.lake')
const canvas = sky.querySelector('canvas')
const ctx = canvas.getContext('2d')
const reduced = matchMedia('(prefers-reduced-motion: reduce)')
const { width, height } = canvas
const beam = ctx.createLinearGradient(0, -110, 0, 18)
beam.addColorStop(0, '#318aff00')
beam.addColorStop(.55, '#20efac66')
beam.addColorStop(.79, '#50ffbbac')
beam.addColorStop(.86, '#94ffdfdf')
beam.addColorStop(1, '#05bbff00')
ctx.fillStyle = beam

let x = .5, y = .5, targetX = x, targetY = y
let frame, last, touched, splash = -Infinity

function reset() {
  cancelAnimationFrame(frame)
  frame = null
  sky.removeAttribute('style')
  ctx.resetTransform()
  ctx.clearRect(0, 0, width, height)
  lake.replaceChildren()
}

function draw(now) {
  const age = now - touched
  if (age >= 2400) return reset()
  const strength = Math.min(1, (2400 - age) / 1600)
  const step = 1 - Math.exp(-Math.max(0, now - last) / 120)
  last = now
  x += (targetX - x) * step
  y += (targetY - y) * step
  const pan = (.5 - x) * strength
  sky.style.setProperty('--far', `${pan * 1.6}%`)
  sky.style.setProperty('--near', `${pan * 3.5}%`)
  sky.style.setProperty('--rise', `${(.5 - y) * strength * 1.7}%`)

  ctx.resetTransform()
  ctx.clearRect(0, 0, width, height)
  const phase = now / 850
  for (let i = 0; i < width; i++) {
    const u = i / width
    const pull = strength * Math.exp(-32 * (u - x) ** 2)
    const crest = .38 + .18 * Math.sin(6 * u - 1.3 + .3 * Math.sin(phase)) + .07 * Math.cos(15 * u + phase)
    const bend = crest + (y - crest) * pull + .035 * Math.sin(u * 35 - phase * 2)
    const shimmer = .77 + .15 * Math.sin(97 * i) + .08 * Math.cos(73 * u + phase)
    ctx.globalAlpha = shimmer * (.26 * strength * (2 * u - 1) ** 2 + .72 * pull)
    ctx.setTransform(1, 0, 0, 1, i, Math.round(height * bend))
    ctx.fillRect(0, -110, 1, 128)
  }
  frame = requestAnimationFrame(draw)
}

function ripple(x, y, delay) {
  const ring = document.createElement('i')
  ring.style.left = `${x * 100}%`
  ring.style.top = `${y * 100}%`
  ring.style.animationDelay = `${delay}ms`
  ring.onanimationend = () => ring.remove()
  lake.append(ring)
}

function interact(event) {
  if (reduced.matches || !event.isPrimary || event.target.closest('a')) return
  if (event.type === 'pointermove' && !event.movementX && !event.movementY) return
  const bounds = canvas.getBoundingClientRect()
  targetX = (event.clientX - bounds.left) / bounds.width
  targetY = Math.min(.95, (event.clientY - bounds.top) / bounds.height)
  touched = performance.now()
  if (!frame) {
    last = touched
    frame = requestAnimationFrame(draw)
  }
  const water = lake.getBoundingClientRect()
  const depth = (event.clientY - water.top) / water.height
  const press = event.type === 'pointerdown'
  if (press || (depth > 0 && touched - splash > 160)) {
    splash = touched
    const across = Math.max(.38, Math.min(.62, (event.clientX - water.left) / water.width))
    const at = depth > 0 ? depth : .08
    ripple(across, at, 0)
    if (press) ripple(across, at, 260)
  }
}

new IntersectionObserver(([entry]) => {
  if (!entry.isIntersecting) reset()
}).observe(header)
reduced.addEventListener('change', reset)
header.addEventListener('pointermove', interact)
header.addEventListener('pointerdown', interact)
