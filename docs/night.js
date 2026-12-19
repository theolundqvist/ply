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
const stars = Array.from({ length: 68 }, () => [Math.random() * width | 0, Math.random() * height * .64 | 0])
let frame, visible, last = 0, scroll = 0
let x = .5, targetX = x, light = 0, touched = -Infinity
let comet = { born: -Infinity }

function aurora(now) {
  const phase = now / 3200
  ctx.fillStyle = beam
  for (let i = 0; i < width; i++) {
    const u = i / width
    const glow = light * Math.exp(-52 * (u - x) ** 2)
    const crest = .36 + .17 * Math.sin(6 * u - 1.3 + .5 * Math.sin(phase)) + .07 * Math.cos(15 * u + phase)
    const bend = crest + .035 * Math.sin(u * 35 - phase * 2) - .045 * glow
    const shimmer = .74 + .15 * Math.sin(97 * i) + .1 * Math.cos(73 * u + phase)
    const edge = (2 * u - 1) ** 2
    ctx.globalAlpha = shimmer * (.11 + (.56 + .09 * Math.sin(phase * 2 + 5 * u)) * edge + .22 * glow)
    ctx.setTransform(1, 0, 0, 1, i, Math.round(height * bend))
    ctx.fillRect(0, -110, 1, 128)
  }
  ctx.resetTransform()
}

function starlight(now) {
  ctx.fillStyle = '#e6fff7'
  stars.forEach(([a, b], i) => {
    ctx.globalAlpha = (.5 + .5 * Math.sin(i + now / 900)) ** 4
    ctx.fillRect(a, b, 1, 1)
  })
  const t = (now - comet.born) / 1650
  if (t >= 1) return
  const direction = comet.x < .5 ? 1 : -1
  for (let i = 0; i < 80; i++) {
    const p = t - i / 440
    if (p < 0) break
    const a = Math.round(width * (comet.x + direction * .62 * p))
    const b = Math.round(height * (comet.y * (1 - p) + .16 * p - .17 * Math.sin(Math.PI * p)))
    ctx.globalAlpha = (1 - p) * (1 - i / 80)
    ctx.fillStyle = i < 6 ? '#fffed7' : '#70ffd4'
    ctx.fillRect(a, b, 3, i < 6 ? 2 : 1)
  }
}

function draw(now) {
  frame = requestAnimationFrame(draw)
  const offset = Math.max(0, window.scrollY)
  if (scroll !== offset) {
    scroll = offset
    sky.style.setProperty('--scroll', `${scroll}px`)
  }
  const elapsed = now - last
  if (elapsed < (now - comet.born < 1650 || now - touched < 900 ? 15 : 80)) return
  last = now
  const step = 1 - Math.exp(-elapsed / 360)
  x += (targetX - x) * step
  light += ((now - touched < 450 ? 1 : 0) - light) * step
  ctx.clearRect(0, 0, width, height)
  aurora(now)
  starlight(now)
}

function ripple(x, y, delay) {
  const ring = document.createElement('i')
  ring.style.left = `${x * 100}%`
  ring.style.top = `${y * 100}%`
  ring.style.animationDelay = `${delay}ms`
  ring.onanimationend = () => ring.remove()
  lake.append(ring)
}

header.addEventListener('pointermove', event => {
  if (!frame || event.pointerType !== 'mouse' || (!event.movementX && !event.movementY)) return
  targetX = event.clientX / header.clientWidth
  touched = performance.now()
})

header.addEventListener('click', event => {
  if (!frame || event.target.closest('a')) return
  const water = lake.getBoundingClientRect()
  if (event.clientY >= water.top) {
    const across = (event.clientX - water.left) / water.width
    if (across < .34 || across > .66) return
    const depth = (event.clientY - water.top) / water.height
    ripple(across, depth, 0)
    ripple(across, depth, 260)
    return
  }
  const bounds = canvas.getBoundingClientRect()
  comet = { born: performance.now(), x: event.clientX / bounds.width, y: (event.clientY - bounds.top) / bounds.height }
})

function update() {
  cancelAnimationFrame(frame)
  if (visible && !reduced.matches) {
    frame = requestAnimationFrame(draw)
  } else {
    touched = comet.born = -Infinity
    frame = null
    light = 0
    if (reduced.matches) {
      scroll = 0
      sky.removeAttribute('style')
    }
    ctx.clearRect(0, 0, width, height)
    lake.replaceChildren()
  }
}

new IntersectionObserver(([entry]) => {
  visible = entry.isIntersecting
  update()
}).observe(sky)
reduced.addEventListener('change', update)
