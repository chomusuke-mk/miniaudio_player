package com.example.miniaudio_player

import android.content.ContentProvider
import android.content.ContentValues
import android.content.res.AssetFileDescriptor
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.FileNotFoundException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread
import kotlin.math.sin

/**
 * Debug-only [ContentProvider] used by `android_e2e_test.dart` to exercise real
 * non-seekable pipe streams (`createPipe` + `UNKNOWN_LENGTH`) and SAF-style
 * virtual typed streams (`openTypedAssetFile`).
 */
class TestStreamContentProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? {
        val cols = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val cursor = MatrixCursor(cols)
        val row = Array<Any?>(cols.size) { idx ->
            when (cols[idx]) {
                OpenableColumns.DISPLAY_NAME -> when (uri.path) {
                    "/virtual_cloud" -> "cloud_generated.wav"
                    "/pipe.wav" -> "live_pipe.wav"
                    else -> null
                }
                OpenableColumns.SIZE -> null
                else -> null
            }
        }
        cursor.addRow(row)
        return cursor
    }

    override fun getType(uri: Uri): String? = when (uri.path) {
        "/pipe.wav", "/virtual_cloud" -> "audio/wav"
        else -> null
    }

    override fun openAssetFile(uri: Uri, mode: String): AssetFileDescriptor? {
        if (uri.path == "/pipe.wav") {
            return openStreamingPipeWav(frequencyHz = 440.0, durationSeconds = 3.0)
        }
        if (uri.path == "/virtual_cloud") {
            throw FileNotFoundException("Virtual cloud URI only supports typed audio streams")
        }
        throw FileNotFoundException("Unknown test URI: $uri")
    }

    override fun openTypedAssetFile(
        uri: Uri,
        mimeTypeFilter: String,
        opts: Bundle?,
    ): AssetFileDescriptor? {
        if (uri.path == "/virtual_cloud" &&
            (mimeTypeFilter == "audio/*" || mimeTypeFilter == "audio/wav" || mimeTypeFilter == "*/*")
        ) {
            return openStreamingPipeWav(frequencyHz = 660.0, durationSeconds = 3.0)
        }
        return super.openTypedAssetFile(uri, mimeTypeFilter, opts)
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int = 0

    private fun openStreamingPipeWav(
        frequencyHz: Double,
        durationSeconds: Double,
    ): AssetFileDescriptor {
        val pipe = ParcelFileDescriptor.createPipe()
        val readEnd = pipe[0]
        val writeEnd = pipe[1]

        val sampleRate = 48000
        val channels = 2
        val totalFrames = (sampleRate * durationSeconds).toInt()
        val dataBytes = totalFrames * channels * 2

        thread(isDaemon = true, name = "test-stream-provider-writer") {
            try {
                ParcelFileDescriptor.AutoCloseOutputStream(writeEnd).use { out ->
                    val header = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN)
                    header.put("RIFF".toByteArray(Charsets.US_ASCII))
                    header.putInt(36 + dataBytes)
                    header.put("WAVE".toByteArray(Charsets.US_ASCII))
                    header.put("fmt ".toByteArray(Charsets.US_ASCII))
                    header.putInt(16)
                    header.putShort(1) // PCM
                    header.putShort(channels.toShort())
                    header.putInt(sampleRate)
                    header.putInt(sampleRate * channels * 2)
                    header.putShort((channels * 2).toShort())
                    header.putShort(16)
                    header.put("data".toByteArray(Charsets.US_ASCII))
                    header.putInt(dataBytes)
                    out.write(header.array())
                    out.flush()

                    // Stream PCM audio in 4096-byte paced chunks so playback starts long
                    // before the pipe reaches EOF, proving progressive non-seekable streaming.
                    val framesPerChunk = 1024 // 1024 * 2 * 2 = 4096 bytes (~21.3ms of audio)
                    val pcm = ByteArray(framesPerChunk * channels * 2)
                    val bb = ByteBuffer.wrap(pcm).order(ByteOrder.LITTLE_ENDIAN)
                    var writtenFrames = 0
                    while (writtenFrames < totalFrames) {
                        val batch = minOf(framesPerChunk, totalFrames - writtenFrames)
                        bb.clear()
                        for (i in 0 until batch) {
                            val idx = writtenFrames + i
                            val sample =
                                (sin(2.0 * Math.PI * frequencyHz * idx / sampleRate) * 14000.0)
                                    .toInt()
                                    .toShort()
                            for (c in 0 until channels) {
                                bb.putShort(sample)
                            }
                        }
                        out.write(pcm, 0, batch * channels * 2)
                        out.flush()
                        writtenFrames += batch
                        Thread.sleep(10)
                    }
                }
            } catch (_: Exception) {
                try {
                    writeEnd.close()
                } catch (_: Exception) {}
            }
        }

        return AssetFileDescriptor(readEnd, 0L, AssetFileDescriptor.UNKNOWN_LENGTH)
    }
}
