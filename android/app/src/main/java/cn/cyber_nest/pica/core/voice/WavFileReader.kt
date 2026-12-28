package cn.cyber_nest.pica.core.voice

import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * 极简 WAV(PCM) 读取工具：只服务于端侧识别的自检 / 调试入口，
 * 把任意采样率、任意声道数的 PCM 统一转换成 16kHz 单声道 [-1,1] 浮点样本。
 */
object WavFileReader {

    fun readMono16k(file: File): FloatArray {
        RandomAccessFile(file, "r").use { raf ->
            val header = ByteArray(12)
            raf.readFully(header)
            require(String(header, 0, 4) == "RIFF" && String(header, 8, 4) == "WAVE") {
                "不是合法的 WAV 文件: " + file.name
            }

            var sampleRate = 0
            var channels = 0
            var bitsPerSample = 0
            var audioFormat = 1
            var dataOffset = -1L
            var dataLength = 0

            while (raf.filePointer + 8 <= raf.length()) {
                val chunkHeader = ByteArray(8)
                raf.readFully(chunkHeader)
                val chunkId = String(chunkHeader, 0, 4)
                val chunkSize = ByteBuffer.wrap(chunkHeader, 4, 4).order(ByteOrder.LITTLE_ENDIAN).int
                val chunkStart = raf.filePointer
                when (chunkId) {
                    "fmt " -> {
                        val fmt = ByteArray(minOf(chunkSize, 40))
                        raf.readFully(fmt)
                        val buffer = ByteBuffer.wrap(fmt).order(ByteOrder.LITTLE_ENDIAN)
                        audioFormat = buffer.short.toInt()
                        channels = buffer.short.toInt()
                        sampleRate = buffer.int
                        buffer.int // byteRate
                        buffer.short // blockAlign
                        bitsPerSample = buffer.short.toInt()
                    }
                    "data" -> {
                        dataOffset = chunkStart
                        dataLength = chunkSize
                    }
                }
                raf.seek(chunkStart + chunkSize + (chunkSize and 1))
                if (dataOffset >= 0) break
            }

            require(dataOffset >= 0 && channels > 0 && sampleRate > 0) { "WAV 缺少 fmt/data 块" }
            require(audioFormat == 1) { "只支持未压缩 PCM WAV，当前 audioFormat=" + audioFormat }

            raf.seek(dataOffset)
            val raw = ByteArray(dataLength)
            raf.readFully(raw)

            val frames = raw.size / (channels * bitsPerSample / 8)
            val mono = FloatArray(frames)
            val buffer = ByteBuffer.wrap(raw).order(ByteOrder.LITTLE_ENDIAN)
            for (frame in 0 until frames) {
                var sum = 0f
                for (channel in 0 until channels) {
                    sum += when (bitsPerSample) {
                        16 -> buffer.short / 32768f
                        8 -> ((buffer.get().toInt() and 0xFF) - 128) / 128f
                        32 -> buffer.int / 2147483648f
                        else -> error("不支持的位深: " + bitsPerSample)
                    }
                }
                mono[frame] = sum / channels
            }
            return resample(mono, sampleRate, VoiceAsrEngine.SAMPLE_RATE)
        }
    }

    private fun resample(input: FloatArray, fromRate: Int, toRate: Int): FloatArray {
        if (fromRate == toRate || input.isEmpty()) return input
        val outputLength = (input.size.toLong() * toRate / fromRate).toInt()
        val output = FloatArray(outputLength)
        val ratio = fromRate.toDouble() / toRate
        for (i in 0 until outputLength) {
            val position = i * ratio
            val left = position.toInt().coerceAtMost(input.size - 1)
            val right = (left + 1).coerceAtMost(input.size - 1)
            val fraction = (position - left).toFloat()
            output[i] = input[left] * (1 - fraction) + input[right] * fraction
        }
        return output
    }
}
