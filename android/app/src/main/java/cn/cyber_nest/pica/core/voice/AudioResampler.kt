package cn.cyber_nest.pica.core.voice

/**
 * 采样率转换。
 *
 * 采集用 48kHz（Android 保证支持的采样率），识别需要 16kHz、留档用 24kHz，
 * 都是 48k 的整数分之一，用「块平均」降采样即可（平均本身带一点低通，抑制混叠）。
 * 非整数倍时退回线性插值。
 */
object AudioResampler {

    fun downsample(input: FloatArray, fromRate: Int, toRate: Int): FloatArray {
        if (input.isEmpty() || fromRate <= toRate) return input
        val factor = fromRate / toRate
        if (factor <= 1) return input
        if (fromRate % toRate != 0) return linear(input, fromRate, toRate)

        val outSize = input.size / factor
        if (outSize == 0) return FloatArray(0)
        val output = FloatArray(outSize)
        for (i in 0 until outSize) {
            var sum = 0f
            val base = i * factor
            for (j in 0 until factor) sum += input[base + j]
            output[i] = sum / factor
        }
        return output
    }

    private fun linear(input: FloatArray, fromRate: Int, toRate: Int): FloatArray {
        val outSize = (input.size.toLong() * toRate / fromRate).toInt()
        if (outSize <= 0) return FloatArray(0)
        val output = FloatArray(outSize)
        val ratio = fromRate.toDouble() / toRate
        for (i in 0 until outSize) {
            val position = i * ratio
            val left = position.toInt().coerceAtMost(input.size - 1)
            val right = (left + 1).coerceAtMost(input.size - 1)
            val fraction = (position - left).toFloat()
            output[i] = input[left] * (1 - fraction) + input[right] * fraction
        }
        return output
    }
}
