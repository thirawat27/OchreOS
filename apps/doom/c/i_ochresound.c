/*
 * DOOM sound module for Ochre: finds sound effect lumps and hands the raw
 * 8-bit samples to the mixer in apps/doom/src/sound.rs, which mixes them
 * into an Ochre audio stream, and passes the MUS songs and the GENMIDI
 * instrument patches to the FM music synthesizer in apps/doom/src/music.rs.
 *
 * Part of the DOOM port; GPL-2.0 like doomgeneric.
 */
#include <stdio.h>
#include <string.h>

#include "doomtype.h"
#include "deh_str.h"
#include "i_sound.h"
#include "m_misc.h"
#include "w_wad.h"
#include "z_zone.h"

/* Mixer (Rust). */
extern int ochre_snd_init(void);
extern void ochre_snd_shutdown(void);
extern void ochre_snd_play(int channel, const unsigned char *data, int len, int rate, int vol, int sep);
extern void ochre_snd_params(int channel, int vol, int sep);
extern void ochre_snd_stop(int channel);
extern int ochre_snd_playing(int channel);

/* Referenced by i_sound.c / m_config.c when FEATURE_SOUND is set. */
int use_libsamplerate = 0;
float libsamplerate_scale = 0.65f;

void I_InitTimidityConfig(void)
{
}

static boolean use_sfx_prefix;

static snddevice_t sound_devices[] = {
    SNDDEVICE_SB, SNDDEVICE_PAS, SNDDEVICE_GUS, SNDDEVICE_WAVEBLASTER, SNDDEVICE_SOUNDCANVAS, SNDDEVICE_AWE32,
};

/* A decoded sound effect: the DMX lump stays cached (PU_STATIC). */
typedef struct {
    const unsigned char *samples;
    int len;
    int rate;
} ochre_sfx_t;

static boolean Init(boolean prefix)
{
    use_sfx_prefix = prefix;
    return ochre_snd_init() ? true : false;
}

static void Shutdown(void)
{
    ochre_snd_shutdown();
}

static int GetSfxLumpNum(sfxinfo_t *sfx)
{
    char name[9];
    if (use_sfx_prefix)
        M_snprintf(name, sizeof(name), "ds%s", DEH_String(sfx->name));
    else
        M_StringCopy(name, DEH_String(sfx->name), sizeof(name));
    return W_CheckNumForName(name);
}

static void Update(void)
{
}

static ochre_sfx_t *Load(sfxinfo_t *sfx)
{
    if (sfx->driver_data)
        return sfx->driver_data;
    if (sfx->lumpnum < 0)
        return NULL;
    int lumplen = W_LumpLength(sfx->lumpnum);
    unsigned char *data = W_CacheLumpNum(sfx->lumpnum, PU_STATIC);
    /* DMX format: u16 format (3), u16 rate, u32 length, 16 pad bytes,
     * samples, 16 pad bytes. */
    if (lumplen < 8 || data[0] != 0x03 || data[1] != 0x00)
        return NULL;
    int rate = data[2] | (data[3] << 8);
    int length = data[4] | (data[5] << 8) | (data[6] << 16) | (data[7] << 24);
    if (length > lumplen - 8 || length <= 48 || rate <= 0)
        return NULL;
    ochre_sfx_t *s = Z_Malloc(sizeof(ochre_sfx_t), PU_STATIC, NULL);
    s->samples = data + 8 + 16;
    s->len = length - 32;
    s->rate = rate;
    sfx->driver_data = s;
    return s;
}

static int StartSound(sfxinfo_t *sfx, int channel, int vol, int sep)
{
    ochre_sfx_t *s = Load(sfx);
    if (!s)
        return -1;
    ochre_snd_play(channel, s->samples, s->len, s->rate, vol, sep);
    return channel;
}

static void UpdateSoundParams(int channel, int vol, int sep)
{
    ochre_snd_params(channel, vol, sep);
}

static void StopSound(int channel)
{
    ochre_snd_stop(channel);
}

static boolean SoundIsPlaying(int channel)
{
    return ochre_snd_playing(channel) ? true : false;
}

/* Sounds are loaded on first use (keeps startup fast). */
static void CacheSounds(sfxinfo_t *sounds, int num_sounds)
{
    (void)sounds;
    (void)num_sounds;
}

sound_module_t DG_sound_module = {
    sound_devices,
    sizeof(sound_devices) / sizeof(*sound_devices),
    Init,
    Shutdown,
    GetSfxLumpNum,
    Update,
    UpdateSoundParams,
    StartSound,
    StopSound,
    SoundIsPlaying,
    CacheSounds,
};

/* ---- music: MUS songs played by the FM synth in music.rs ----------------- */

extern int ochre_mus_init(const unsigned char *genmidi, int len);
extern void ochre_mus_volume(int volume);
extern void ochre_mus_pause(int paused);
extern unsigned int ochre_mus_register(const void *data, int len);
extern void ochre_mus_unregister(unsigned int handle);
extern void ochre_mus_play(unsigned int handle, int looping);
extern void ochre_mus_stop(void);
extern int ochre_mus_playing(void);

static snddevice_t music_devices[] = {
    SNDDEVICE_PAS, SNDDEVICE_GUS, SNDDEVICE_WAVEBLASTER, SNDDEVICE_SOUNDCANVAS, SNDDEVICE_GENMIDI, SNDDEVICE_AWE32, SNDDEVICE_SB,
};

static boolean MusInit(void)
{
    /* The OPL instrument patches come with the IWAD. */
    int lump = W_CheckNumForName("GENMIDI");
    if (lump < 0)
        return false;
    const unsigned char *genmidi = W_CacheLumpNum(lump, PU_STATIC);
    return ochre_mus_init(genmidi, W_LumpLength(lump)) ? true : false;
}

static void MusShutdown(void) { ochre_mus_stop(); }
static void MusSetVolume(int v) { ochre_mus_volume(v); }
static void MusPause(void) { ochre_mus_pause(1); }
static void MusResume(void) { ochre_mus_pause(0); }

/* The song is copied, so the lump may be purged afterwards. The handle is
 * a small non-zero number (NULL means "cannot play this"). */
static void *MusRegister(void *data, int len)
{
    return (void *)(unsigned long)ochre_mus_register(data, len);
}

static void MusUnregister(void *h) { ochre_mus_unregister((unsigned int)(unsigned long)h); }
static void MusPlay(void *h, boolean loop) { ochre_mus_play((unsigned int)(unsigned long)h, loop); }
static void MusStop(void) { ochre_mus_stop(); }
static boolean MusPlaying(void) { return ochre_mus_playing() ? true : false; }

music_module_t DG_music_module = {
    music_devices,
    sizeof(music_devices) / sizeof(*music_devices),
    MusInit,
    MusShutdown,
    MusSetVolume,
    MusPause,
    MusResume,
    MusRegister,
    MusUnregister,
    MusPlay,
    MusStop,
    MusPlaying,
    NULL,
};
