"""Render the Rufix logo with Blender: a white USB stick with ASCII Tux on it.

Usage (headless):
    blender --background --factory-startup --python packaging/logo/rufix-logo.py -- \
        --out packaging/logo/rufix-logo.png --icons packaging/appimage/icons

The background is transparent. The text uses DejaVu Sans Mono Bold (falls back
to any monospace font found below, then Blender's built-in font).
"""

import argparse
import math
import os
import sys

import bpy
from mathutils import Vector

# The classic low-resolution ASCII Tux.
TUX = [
    "    .--.   ",
    "   |o_o |  ",
    "   |:_/ |  ",
    "  //   \\ \\ ",
    " (|     | )",
    "/'\\_   _/`\\",
    "\\___)=(___/",
]

FONT_CANDIDATES = [
    "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
    "/usr/share/fonts/TTF/Hack-Bold.ttf",
    "/usr/share/fonts/liberation/LiberationMono-Bold.ttf",
]

# Standard hicolor icon theme sizes for the app icon (--icons).
ICON_SIZES = (512, 256, 128, 64, 48, 32)

# Stick dimensions (Blender units). Front face points at -Y, top at +Z.
BODY_W, BODY_D, BODY_H = 1.0, 0.36, 1.7
PLUG_W, PLUG_D, PLUG_H = 0.62, 0.24, 0.62


def parse_args():
    argv = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
    p = argparse.ArgumentParser()
    p.add_argument("--out", default="rufix-logo.png")
    p.add_argument("--size", type=int, default=1024)
    p.add_argument("--samples", type=int, default=512)
    p.add_argument("--blend", default=None, help="also save the scene as .blend")
    p.add_argument("--icons", default=None, metavar="DIR",
                   help="also render rufix-<N>.png app icons at the hicolor sizes into DIR")
    p.add_argument("--length", type=float, default=BODY_H,
                   help="body length; width is 1.0 (plug adds about 0.65)")
    p.add_argument("--fill", type=float, default=0.9,
                   help="share of the frame the stick spans along its longest side")
    p.add_argument("--tilt-left", type=float, default=20.0, help="degrees")
    p.add_argument("--tilt-back", type=float, default=18.0, help="degrees")
    p.add_argument("--turn", type=float, default=-12.0, help="degrees around vertical")
    return p.parse_args(argv)


def principled(name):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    return m, m.node_tree.nodes["Principled BSDF"], m.node_tree


def set_inputs(bsdf, **values):
    for key, value in values.items():
        name = key.replace("_", " ")
        if name in bsdf.inputs:
            bsdf.inputs[name].default_value = value


def plastic_material():
    """White injection-moulded ABS with a fine spark-eroded (VDI) texture.

    Matte-satin sheen; the grain comes from a Voronoi pit pattern plus fine
    noise, both driving bump and a little roughness variation.
    """
    m, bsdf, nt = principled("Plastic")
    set_inputs(bsdf, Base_Color=(0.70, 0.70, 0.68, 1), Roughness=0.5,
               Subsurface_Weight=0.06, Subsurface_Scale=0.03,
               Specular_IOR_Level=0.5)
    coord = nt.nodes.new("ShaderNodeTexCoord")

    pits = nt.nodes.new("ShaderNodeTexVoronoi")
    pits.feature = "F1"
    pits.inputs["Scale"].default_value = 55.0
    pits.inputs["Randomness"].default_value = 1.0
    nt.links.new(coord.outputs["Object"], pits.inputs["Vector"])

    grain = nt.nodes.new("ShaderNodeTexNoise")
    grain.inputs["Scale"].default_value = 160.0
    grain.inputs["Detail"].default_value = 6.0
    grain.inputs["Roughness"].default_value = 0.7
    nt.links.new(coord.outputs["Object"], grain.inputs["Vector"])

    mix = nt.nodes.new("ShaderNodeMath")
    mix.operation = "MULTIPLY_ADD"  # pits * 0.7 + grain
    mix.inputs[1].default_value = 0.7
    nt.links.new(pits.outputs["Distance"], mix.inputs[0])
    nt.links.new(grain.outputs["Fac"], mix.inputs[2])

    rough = nt.nodes.new("ShaderNodeMapRange")
    rough.inputs["From Max"].default_value = 1.7
    rough.inputs["To Min"].default_value = 0.34
    rough.inputs["To Max"].default_value = 0.72
    nt.links.new(mix.outputs["Value"], rough.inputs["Value"])
    nt.links.new(rough.outputs["Result"], bsdf.inputs["Roughness"])

    bump = nt.nodes.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.8
    bump.inputs["Distance"].default_value = 0.004
    nt.links.new(mix.outputs["Value"], bump.inputs["Height"])
    nt.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])
    return m


def metal_material():
    """Stamped, nickel-plated steel as on USB-A plugs.

    Bright cool silver, mostly smooth with fine lengthwise draw lines from the
    stamping die; reflections stay fairly sharp.
    """
    m, bsdf, nt = principled("Metal")
    set_inputs(bsdf, Base_Color=(0.80, 0.80, 0.82, 1), Metallic=1.0,
               Roughness=0.16, Anisotropic=0.0)
    coord = nt.nodes.new("ShaderNodeTexCoord")

    lines_map = nt.nodes.new("ShaderNodeMapping")
    lines_map.inputs["Scale"].default_value = (900.0, 900.0, 3.0)
    nt.links.new(coord.outputs["Object"], lines_map.inputs["Vector"])
    lines = nt.nodes.new("ShaderNodeTexNoise")
    lines.inputs["Detail"].default_value = 3.0
    nt.links.new(lines_map.outputs["Vector"], lines.inputs["Vector"])

    scratch_map = nt.nodes.new("ShaderNodeMapping")
    scratch_map.inputs["Scale"].default_value = (60.0, 60.0, 4.0)
    scratch_map.inputs["Rotation"].default_value = (0.0, math.radians(25), 0.0)
    nt.links.new(coord.outputs["Object"], scratch_map.inputs["Vector"])
    scratch = nt.nodes.new("ShaderNodeTexNoise")
    scratch.inputs["Detail"].default_value = 2.0
    nt.links.new(scratch_map.outputs["Vector"], scratch.inputs["Vector"])
    scratch_mask = nt.nodes.new("ShaderNodeMapRange")
    scratch_mask.inputs["From Min"].default_value = 0.66
    scratch_mask.inputs["From Max"].default_value = 0.70
    nt.links.new(scratch.outputs["Fac"], scratch_mask.inputs["Value"])

    rough = nt.nodes.new("ShaderNodeMapRange")
    rough.inputs["To Min"].default_value = 0.10
    rough.inputs["To Max"].default_value = 0.20
    nt.links.new(lines.outputs["Fac"], rough.inputs["Value"])
    rough_total = nt.nodes.new("ShaderNodeMath")
    rough_total.operation = "MULTIPLY_ADD"  # scratches * 0.12 + lines
    rough_total.inputs[1].default_value = 0.0
    nt.links.new(scratch_mask.outputs["Result"], rough_total.inputs[0])
    nt.links.new(rough.outputs["Result"], rough_total.inputs[2])
    nt.links.new(rough_total.outputs["Value"], bsdf.inputs["Roughness"])

    bump = nt.nodes.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.06
    bump.inputs["Distance"].default_value = 0.0005
    nt.links.new(lines.outputs["Fac"], bump.inputs["Height"])
    nt.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])
    return m


def simple_material(name, color, roughness, metallic=0.0, specular=0.5):
    m, bsdf, _ = principled(name)
    set_inputs(bsdf, Base_Color=(*color, 1), Roughness=roughness,
               Metallic=metallic, Specular_IOR_Level=specular)
    return m


def box(name, size, location, mat, bevel=0.0, segments=6, parent=None):
    bpy.ops.mesh.primitive_cube_add(size=1, location=location)
    ob = bpy.context.active_object
    ob.name = name
    ob.scale = size
    bpy.ops.object.transform_apply(scale=True)
    if bevel > 0:
        mod = ob.modifiers.new("Bevel", "BEVEL")
        mod.width = bevel
        mod.segments = segments
        mod.limit_method = "NONE"
        mod.harden_normals = False
    bpy.ops.object.shade_smooth()
    if mat:
        ob.data.materials.append(mat)
    if parent:
        ob.parent = parent
    return ob


def cut(target, cutter):
    mod = target.modifiers.new("Cut", "BOOLEAN")
    mod.operation = "DIFFERENCE"
    mod.object = cutter
    cutter.hide_render = True
    cutter.hide_viewport = True


def frame_stick(scene, cam, target, rig, fill):
    """Aim at the stick's centre and set the lens so it spans `fill` of the frame."""
    from bpy_extras.object_utils import world_to_camera_view

    bpy.context.view_layer.update()
    pts = []
    for ob in rig.children:
        if ob.type == "MESH" and not ob.hide_render:
            pts += [ob.matrix_world @ Vector(c) for c in ob.bound_box]
    centre = sum(pts, Vector()) / len(pts)
    offset = cam.location - target.location
    target.location = centre
    cam.location = centre + offset
    for _ in range(4):
        bpy.context.view_layer.update()
        uv = [world_to_camera_view(scene, cam, p) for p in pts]
        xs, ys = [c.x for c in uv], [c.y for c in uv]
        span = max(max(xs) - min(xs), max(ys) - min(ys))
        cam.data.lens *= fill / span
        # Re-centre on the projected bounds, not just the 3D centre.
        bpy.context.view_layer.update()
        uv = [world_to_camera_view(scene, cam, p) for p in pts]
        dx = (min(c.x for c in uv) + max(c.x for c in uv)) / 2 - 0.5
        dy = (min(c.y for c in uv) + max(c.y for c in uv)) / 2 - 0.5
        cam.data.shift_x += dx
        cam.data.shift_y += dy


def build(args):
    global BODY_H
    BODY_H = args.length
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene

    white = plastic_material()
    metal = metal_material()
    ink = simple_material("Ink", (0.012, 0.012, 0.014), 0.55, specular=0.3)
    seam = simple_material("Seam", (0.05, 0.05, 0.05), 0.8)
    shadowed = simple_material("Inside", (0.02, 0.02, 0.02), 0.6)
    tongue_mat = simple_material("Tongue", (0.75, 0.75, 0.73), 0.4)
    gold = simple_material("Gold", (1.0, 0.76, 0.34), 0.25, metallic=1.0)

    rig = bpy.data.objects.new("Stick", None)
    scene.collection.objects.link(rig)

    # Body: one rounded block split by a hairline parting seam, dark core behind it.
    body = box("Body", (BODY_W, BODY_D, BODY_H), (0, 0, 0), white, bevel=0.06, segments=10,
               parent=rig)
    seam_cutter = box("SeamCutter", (BODY_W + 1, 0.006, BODY_H + 1), (0, 0, 0), None, parent=rig)
    body.modifiers["Bevel"].show_render = True
    cut(body, seam_cutter)
    # Same rounded outline as the body, squashed thin so it hides inside it.
    core = box("Core", (BODY_W - 0.03, BODY_D, BODY_H - 0.03), (0, 0, 0), seam, bevel=0.05,
               segments=12, parent=rig)
    core.scale.y = 0.15

    # Collar where the plug leaves the body.
    top = BODY_H / 2
    box("Collar", (PLUG_W + 0.08, PLUG_D + 0.08, 0.08), (0, 0, top + 0.02), white,
        bevel=0.025, segments=4, parent=rig)

    # USB-A plug: hollow shell (open at the tip) with two square latch holes per side.
    plug_z = top + 0.04 + PLUG_H / 2
    shell = box("Shell", (PLUG_W, PLUG_D, PLUG_H), (0, 0, plug_z), metal, parent=rig)
    bpy.context.view_layer.objects.active = shell
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="DESELECT")
    bpy.ops.object.mode_set(mode="OBJECT")
    for poly in shell.data.polygons:
        poly.select = poly.normal.z > 0.9
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.delete(type="FACE")
    bpy.ops.object.mode_set(mode="OBJECT")
    for poly in shell.data.polygons:
        poly.use_smooth = False  # flat sheet metal: smooth normals streak around the holes
    solid = shell.modifiers.new("Wall", "SOLIDIFY")
    solid.thickness = 0.014
    solid.offset = -1
    for x in (-0.13, 0.13):
        hole = box("HoleCutter", (0.1, PLUG_D * 2, 0.1), (x, 0, plug_z + 0.1), None,
                   parent=rig)
        cut(shell, hole)
    bev = shell.modifiers.new("Edges", "BEVEL")
    bev.width = 0.004
    bev.segments = 2
    bev.limit_method = "ANGLE"

    # Inside the plug: dark cavity, plastic tongue with four gold contacts.
    box("Cavity", (PLUG_W - 0.03, PLUG_D - 0.03, PLUG_H - 0.05), (0, 0, plug_z - 0.03),
        shadowed, parent=rig)
    t_d = (PLUG_D - 0.03) * 0.45
    t_y = (PLUG_D - 0.03) / 2 - t_d / 2
    box("Tongue", (PLUG_W - 0.03, t_d, PLUG_H - 0.04), (0, t_y, plug_z - 0.02), tongue_mat,
        parent=rig)
    for i in range(4):
        x = -0.18 + i * 0.12
        box("Contact", (0.07, 0.004, 0.3), (x, t_y - t_d / 2 - 0.002, plug_z + 0.08), gold,
            parent=rig)

    # ASCII Tux, pad-printed flush on the front face.
    curve = bpy.data.curves.new("Tux", "FONT")
    curve.body = "\n".join(TUX)
    font_path = next((f for f in FONT_CANDIDATES if os.path.exists(f)), None)
    if font_path:
        curve.font = bpy.data.fonts.load(font_path)
    curve.align_x = "CENTER"
    curve.align_y = "CENTER"
    text = bpy.data.objects.new("Tux", curve)
    scene.collection.objects.link(text)
    text.data.materials.append(ink)
    text.rotation_euler = (math.radians(90), 0, 0)
    bpy.context.view_layer.update()
    s = (BODY_W * 0.74) / text.dimensions.x
    text.scale = (s, s, s)
    text.location = (0, -BODY_D / 2 - 0.0008, -0.01 * BODY_H)
    text.parent = rig

    # Smooth only the rounded edges; flat faces keep crisp, undistorted normals.
    for ob in list(scene.objects):
        if ob.type == "MESH" and not ob.hide_render and ob.name != "Shell":
            bpy.ops.object.select_all(action="DESELECT")
            ob.select_set(True)
            bpy.context.view_layer.objects.active = ob
            bpy.ops.object.shade_auto_smooth(angle=math.radians(35))

    # Tilt: top leans left, then away from the camera, plus a small turn.
    rig.rotation_mode = "XYZ"
    rig.rotation_euler = (
        math.radians(-args.tilt_back),
        math.radians(-args.tilt_left),
        math.radians(args.turn),
    )

    # Perspective camera, a little above the stick, long lens like product shots.
    target = bpy.data.objects.new("Target", None)
    scene.collection.objects.link(target)
    target.location = (0, 0, 0.25)
    cam_data = bpy.data.cameras.new("Camera")
    cam_data.lens = 100
    cam_data.dof.use_dof = True
    cam_data.dof.focus_object = target
    cam_data.dof.aperture_fstop = 5.6
    cam = bpy.data.objects.new("Camera", cam_data)
    scene.collection.objects.link(cam)
    cam.location = (0.6, -11.5, 2.6)
    track = cam.constraints.new("TRACK_TO")
    track.target = target
    track.track_axis = "TRACK_NEGATIVE_Z"
    track.up_axis = "UP_Y"
    scene.camera = cam
    scene.render.resolution_x = args.size  # framing needs the final aspect
    scene.render.resolution_y = args.size
    frame_stick(scene, cam, target, rig, args.fill)

    # Studio lighting: rectangular softboxes and strips, which also show up as
    # clean gradient reflections in the metal. Lights are never seen directly.
    target_pt = Vector((0, 0, 0.3))

    def softbox(name, loc, energy, size_x, size_y, color=(1, 1, 1)):
        d = bpy.data.lights.new(name, "AREA")
        d.shape = "RECTANGLE"
        d.size = size_x
        d.size_y = size_y
        d.energy = energy
        d.color = color
        d.spread = math.radians(120)
        ob = bpy.data.objects.new(name, d)
        scene.collection.objects.link(ob)
        ob.location = loc
        ob.rotation_euler = (target_pt - Vector(loc)).to_track_quat("-Z", "Y").to_euler()
        ob.visible_camera = False

    softbox("Key", (-6.5, -1.5, 5.0), 520, 3.0, 4.0, (1.0, 0.97, 0.92))
    softbox("RimStrip", (4.5, 3.5, 2.0), 420, 0.6, 6.0, (0.95, 0.97, 1.0))
    softbox("TopStrip", (0.0, -1.0, 7.0), 180, 5.0, 0.8)
    softbox("FillCard", (3.5, -6.0, -1.5), 90, 6.0, 3.0, (0.94, 0.96, 1.0))
    softbox("Kicker", (-5.0, 3.0, -1.0), 150, 0.6, 5.0)

    # Gradient reflection card exactly where the front faces mirror to, as in a
    # product studio: the metal and the plastic sheen read as a smooth falloff
    # instead of a blown-out patch. Only glossy rays see it.
    rig_rot = rig.rotation_euler.to_matrix()
    normal = (rig_rot @ Vector((0, -1, 0))).normalized()
    face_pt = rig_rot @ Vector((0, -BODY_D / 2, top))
    view = (face_pt - cam.location).normalized()
    refl = (view - 2 * view.dot(normal) * normal).normalized()
    bpy.ops.mesh.primitive_plane_add(size=1, location=face_pt + refl * 6.0)
    card = bpy.context.active_object
    card.name = "GradientCard"
    card.scale = (5.0, 5.0, 1.0)
    card.rotation_euler = (-refl).to_track_quat("Z", "Y").to_euler()
    card_mat = bpy.data.materials.new("CardLight")
    card_mat.use_nodes = True
    cnt = card_mat.node_tree
    cnt.nodes.remove(cnt.nodes["Principled BSDF"])
    emit = cnt.nodes.new("ShaderNodeEmission")
    tex = cnt.nodes.new("ShaderNodeTexCoord")
    sep = cnt.nodes.new("ShaderNodeSeparateXYZ")
    ramp = cnt.nodes.new("ShaderNodeValToRGB")
    ramp.color_ramp.elements[0].position = 0.15
    ramp.color_ramp.elements[0].color = (0.02, 0.02, 0.02, 1)
    ramp.color_ramp.elements[1].position = 0.95
    ramp.color_ramp.elements[1].color = (1, 1, 1, 1)
    cnt.links.new(tex.outputs["Generated"], sep.inputs["Vector"])
    cnt.links.new(sep.outputs["Y"], ramp.inputs["Fac"])
    cnt.links.new(ramp.outputs["Color"], emit.inputs["Color"])
    emit.inputs["Strength"].default_value = 3.0
    cnt.links.new(emit.outputs["Emission"], cnt.nodes["Material Output"].inputs["Surface"])
    card.data.materials.append(card_mat)
    card.visible_camera = False
    card.visible_diffuse = False
    card.visible_transmission = False
    card.visible_volume_scatter = False
    card.visible_shadow = False

    # Dim studio HDRI underneath for ambient light and soft reflections.
    world = bpy.data.worlds.new("World")
    world.use_nodes = True
    nt = world.node_tree
    bg = nt.nodes["Background"]
    bg.inputs["Strength"].default_value = 0.18
    hdri_dir = bpy.utils.system_resource("DATAFILES", path="studiolights/world")
    hdri = os.path.join(hdri_dir or "", "studio.exr")
    if os.path.exists(hdri):
        env = nt.nodes.new("ShaderNodeTexEnvironment")
        env.image = bpy.data.images.load(hdri)
        nt.links.new(env.outputs["Color"], bg.inputs["Color"])
    else:
        bg.inputs["Color"].default_value = (0.8, 0.82, 0.86, 1)
    scene.world = world

    # Render settings.
    scene.render.engine = "CYCLES"
    scene.cycles.samples = args.samples
    scene.cycles.use_denoising = True
    scene.cycles.denoising_input_passes = "RGB_ALBEDO_NORMAL"
    scene.cycles.denoising_prefilter = "ACCURATE"
    scene.render.film_transparent = True
    scene.render.resolution_x = args.size
    scene.render.resolution_y = args.size
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGBA"
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.look = "AgX - Medium High Contrast"
    scene.render.filepath = os.path.abspath(args.out)


def main():
    args = parse_args()
    build(args)
    if args.blend:
        bpy.ops.wm.save_as_mainfile(filepath=os.path.abspath(args.blend))
    scene = bpy.context.scene
    bpy.ops.render.render(write_still=True)
    print("Wrote", scene.render.filepath)
    if args.icons:
        # Render each size natively: Cycles' pixel filter antialiases better
        # than shrinking the large image, and the framing is size-independent.
        os.makedirs(args.icons, exist_ok=True)
        for size in ICON_SIZES:
            scene.render.resolution_x = scene.render.resolution_y = size
            scene.render.filepath = os.path.join(os.path.abspath(args.icons), f"rufix-{size}.png")
            bpy.ops.render.render(write_still=True)
            print("Wrote", scene.render.filepath)


main()
