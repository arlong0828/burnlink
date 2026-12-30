const SIZE = 480
const PATIENCE = 8000

/** One frame of a video, or nothing when the browser cannot decode it. */
function frame(url: string): Promise<HTMLVideoElement> {
  return new Promise((resolve, reject) => {
    const video = document.createElement('video')
    setTimeout(() => reject(new Error('timeout')), PATIENCE)
    video.muted = true
    video.playsInline = true
    video.preload = 'auto'
    video.onerror = () => reject(new Error('unsupported'))
    // The very first frame is often black.
    video.onloadeddata = () => { video.currentTime = Math.min(0.5, video.duration / 2 || 0) }
    video.onseeked = () => resolve(video)
    video.src = url
  })
}

/** A small JPEG of the file as base64, made on this device. Empty when that is impossible. */
export async function thumbnail(file: File): Promise<string> {
  const url = URL.createObjectURL(file)
  try {
    const video = file.type.startsWith('video/') ? await frame(url) : undefined
    const source = video ?? await createImageBitmap(file)
    const [width, height] = source instanceof HTMLVideoElement
      ? [source.videoWidth, source.videoHeight] : [source.width, source.height]
    const scale = Math.min(1, SIZE / Math.max(width, height))
    const canvas = document.createElement('canvas')
    canvas.width = Math.max(1, Math.round(width * scale))
    canvas.height = Math.max(1, Math.round(height * scale))
    const context = canvas.getContext('2d')
    if (!context) return ''
    // JPEG has no transparency and would show it as black.
    context.fillStyle = '#fff'
    context.fillRect(0, 0, canvas.width, canvas.height)
    context.drawImage(source, 0, 0, canvas.width, canvas.height)
    return canvas.toDataURL('image/jpeg', 0.7).split(',')[1] ?? ''
  } catch {
    return ''
  } finally {
    URL.revokeObjectURL(url)
  }
}
