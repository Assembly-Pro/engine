from manim import Scene, Square


class Box(Scene):
    def construct(self):
        self.add(Square().shift([self.frame_time - 0.5, 0, 0]))
