package com.salinha.p2p.state

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RoomPasswordValidationTest {
    @Test
    fun `empty or blank password is valid and resolves to null`() {
        val empty = validateRoomPassword("")
        assertTrue(empty is RoomPasswordValidation.Valid)
        assertNull((empty as RoomPasswordValidation.Valid).password)

        val blank = validateRoomPassword("   \t ")
        assertTrue(blank is RoomPasswordValidation.Valid)
        assertNull((blank as RoomPasswordValidation.Valid).password)
    }

    @Test
    fun `password within 4 to 64 chars is trimmed and valid`() {
        val minValid = validateRoomPassword("  1234  ")
        assertEquals(RoomPasswordValidation.Valid("1234"), minValid)

        val maxValid = validateRoomPassword("a".repeat(64))
        assertEquals(RoomPasswordValidation.Valid("a".repeat(64)), maxValid)
    }

    @Test
    fun `password shorter than 4 or longer than 64 chars is invalid`() {
        assertTrue(validateRoomPassword("123") is RoomPasswordValidation.Invalid)
        assertTrue(validateRoomPassword("a".repeat(65)) is RoomPasswordValidation.Invalid)
    }
}
