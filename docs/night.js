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
const dipper = [[.1, .41], [.145, .44], [.163, .32], [.104, .28], [.1, .41], [.072, .44], [.055, .5], [.025, .49]]
const points = []
let started, marked = -Infinity, pen

function aurora(now) {
  const phase = now / 3200
  const pulse = (now - marked) / 1600
  ctx.fillStyle = beam
  for (let i = 0; i < width; i++) {
    const u = i / width
    const glow = light * Math.exp(-52 * (u - x) ** 2)
    const crest = .36 + .17 * Math.sin(6 * u - 1.3 + .5 * Math.sin(phase)) + .07 * Math.cos(15 * u + phase)
    const wave = pulse < 1 ? (1 - pulse) * Math.sin(17 * pulse - 20 * Math.abs(u - points.at(-1)[0])) : 0
    const bend = crest + .035 * Math.sin(u * 35 - phase * 2) - .045 * glow + .11 * wave
    const shimmer = .74 + .15 * Math.sin(97 * i) + .1 * Math.cos(73 * u + phase)
    const edge = (2 * u - 1) ** 2
    ctx.globalAlpha = shimmer * (.11 + (.56 + .09 * Math.sin(phase * 2 + 5 * u)) * edge + .18 * glow + .22 * Math.abs(wave))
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
  const demo = !points.length
  const age = now - (demo ? started : marked)
  const path = demo ? dipper : points
  const fade = Math.min(1, ((demo ? 6200 : 9500) - age) / 1800)
  if (fade <= 0 || (demo && innerWidth <= 700)) return
  const end = demo ? age / 300 : path.length - 1
  ctx.lineWidth = .55
  ctx.strokeStyle = '#d7fffa'
  ctx.shadowColor = '#89fff8'
  ctx.shadowBlur = 4
  ctx.beginPath()
  path.forEach(([u, v], i) => {
    if (i > end + 1) return
    const a = u * width, b = v * height
    if (i > end) {
      const [fromX, fromY] = path[i - 1]
      ctx.lineTo(a + (fromX * width - a) * (i - end), b + (fromY * height - b) * (i - end))
      return
    }
    ctx.lineTo(a, b)
    const flash = demo ? (end - i) * 300 : i === end ? age : 1000
    ctx.globalAlpha = fade * .96
    const size = flash < 500 ? 1 + 3 * (1 - flash / 500) : 1
    ctx.fillRect(a - size, b - 1, size * 2, 2)
    ctx.fillRect(a - 1, b - size, 2, size * 2)
  })
  ctx.globalAlpha = fade * (demo ? .48 : .86)
  ctx.stroke()
  ctx.shadowBlur = 0
}

function draw(now) {
  frame = requestAnimationFrame(draw)
  const offset = Math.max(0, window.scrollY)
  if (scroll !== offset) {
    scroll = offset
    sky.style.setProperty('--scroll', `${scroll}px`)
  }
  started ??= now
  const elapsed = now - last
  if (elapsed < (now - marked < 1650 || now - touched < 900 ? 15 : 80)) return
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
  if (pen === event.pointerId && header.hasPointerCapture(pen)) {
    plot(event, true)
    return
  }
  if (!frame || event.pointerType !== 'mouse' || (!event.movementX && !event.movementY)) return
  targetX = event.clientX / header.clientWidth
  touched = performance.now()
})

function plot(event, dragging) {
  const bounds = canvas.getBoundingClientRect()
  const u = event.clientX / bounds.width, v = (event.clientY - bounds.top) / bounds.height
  const now = performance.now()
  if (now - marked >= 9500) points.length = 0
  if (dragging && points.length) {
    const [a, b] = points.at(-1)
    if (Math.hypot((u - a) * bounds.width, (v - b) * bounds.height) < 44) return
  }
  if (points.length === 32) points.shift()
  points.push([u, v])
  marked = now
}

header.addEventListener('pointerdown', event => {
  if (!frame || !event.isPrimary || event.button || event.target.closest('a')) return
  const water = lake.getBoundingClientRect()
  if (event.clientY >= water.top) {
    const across = (event.clientX - water.left) / water.width
    if (across < .34 || across > .66) return
    const depth = (event.clientY - water.top) / water.height
    ripple(across, depth, 0)
    ripple(across, depth, 260)
    return
  }
  plot(event, false)
  pen = event.pointerId
  header.setPointerCapture(pen)
})

function update() {
  cancelAnimationFrame(frame)
  if (visible && !reduced.matches) {
    frame = requestAnimationFrame(draw)
  } else {
    touched = marked = -Infinity
    pen = undefined
    points.length = 0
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
