using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;

namespace SkyFeather;

/// <summary>
/// The one place the radial ring is drawn. Both the live menu
/// (<see cref="RadialWindow"/>) and the settings preview
/// (<c>MainWindow.DrawRadialEditor</c>) render through this, so they stay
/// identical instead of drifting as two hand-kept copies.
/// </summary>
public sealed class RadialVisual
{
    public required List<System.Windows.Shapes.Path> Segments { get; init; }
    public required List<Grid> Labels { get; init; }
    public required List<System.Windows.Shapes.Path> HighlightSegments { get; init; }
    public required List<Grid> HighlightLabels { get; init; }
    public required List<Canvas> Groups { get; init; }
    public required Brush NormalFill { get; init; }
    public required Grid CenterGroup { get; init; }
    public required Ellipse CenterEllipse { get; init; }
    public required FrameworkElement CenterGlyph { get; init; }
}

public sealed class RadialBitmapCache
{
    public required ImageSource Background { get; init; }
    public required IReadOnlyList<RadialBitmapTile> NormalRegions { get; init; }
    public required IReadOnlyList<RadialBitmapTile> Highlights { get; init; }
}

public sealed class RadialBitmapTile
{
    public required ImageSource Source { get; init; }
    public required Rect Bounds { get; init; }
}

public static class RadialRenderer
{
    public const double Size = 378;
    // The ring is drawn at 0.8 of the window. Ring sectors grow to 0.9, while
    // the centre keeps its original growth to 1.0.
    public const double Scale = 0.8;
    public const double Cx = 189, Cy = 189;
    public const double Outer = 180 * Scale;
    public const double Inner = 22 * Scale;
    private const double LabelRadius = 122 * Scale;
    private const double LabelFontSize = 14 * Scale;
    private const double LabelBoxWidth = 82 * Scale;
    private const double LabelBoxHeight = 44 * Scale;

    public const double NormalOpacity = 0.5;
    public const double HoverOpacity = 0.9;
    public const double HoverBackgroundOpacity = 0.8;
    public const double DormantOpacity = 0.001;
    public const double HoverScale = 1.0 / Scale;
    public const double SectorHoverScale = 0.9 / Scale;
    public const double BitmapSupersampling = 2.0;
    public static readonly Duration HoverDuration = new(TimeSpan.FromMilliseconds(150));

    public static readonly Brush HighlightFill = Frozen(Color.FromRgb(0x00, 0xB7, 0xFF));
    public static readonly Brush SegmentStroke = Frozen(Color.FromArgb(225, 70, 70, 70));
    public static readonly Brush CenterStroke = Frozen(Color.FromArgb(235, 115, 115, 115));
    // Bright, near-white core for the neon edge (laser-blade look); the glow
    // colour is the same blue as the fill.
    public static readonly Brush NeonStroke = Frozen(Color.FromRgb(0xCC, 0xF3, 0xFF));

    public static readonly Brush CenterFill = Frozen(Color.FromArgb(245, 25, 25, 25));

    private static Brush Frozen(Color color)
    {
        var brush = new SolidColorBrush(color);
        brush.Freeze();
        return brush;
    }

    // A sector's name as the menu shows it: wrapped by word, and with more of it than the box holds cut to an
    // ellipsis on the last line that fits.
    private static TextBlock Label(string caption) => new()
    {
        Text = caption,
        Foreground = Brushes.White, FontFamily = new FontFamily("Segoe UI"), FontSize = LabelFontSize,
        FontWeight = FontWeights.SemiBold, TextAlignment = TextAlignment.Center,
        TextWrapping = TextWrapping.Wrap, TextTrimming = TextTrimming.CharacterEllipsis,
        HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center
    };

    // Whether the menu shows a name whole in a sector: on the lines the label's box holds, with no ellipsis.
    // The editor asks this before it takes a name, so it is the menu's own label, laid out in the box's width.
    internal static bool NameFits(string name)
    {
        var label = Label(name);
        label.Measure(new Size(LabelBoxWidth, double.PositiveInfinity));
        return label.DesiredSize.Height <= LabelBoxHeight;
    }

    // The centre's sign for a touch that only closes the menu, and for a right click (drawn as a mouse with
    // its right button lit). The centre shows the name of any other action.
    internal const string CancelGlyph = "×";
    internal const string RightClickGlyph = "\U0001F5B1";

    private static string? CenterSign(ActionKind kind) => kind switch
    {
        ActionKind.None => CancelGlyph,
        ActionKind.RightClick => RightClickGlyph,
        _ => null
    };

    // What the centre of the menu shows for its binding: what a touch of it does.
    internal static string GlyphFor(ButtonBinding center) => CenterSign(center.Kind) ?? center.Name;

    // The width of the one line of a name in the centre: the chord of the centre's circle at the top and the
    // bottom of the line (1.33 of the font size, as Segoe UI spaces its lines), less the rim.
    private static readonly double CenterNameWidth = 2 * Math.Sqrt(Inner * Inner - Math.Pow(LabelFontSize * 1.33 / 2, 2)) - 4;

    // A name as the centre shows it: on one line, and with more of it than the line holds cut to an ellipsis.
    private static TextBlock CenterName(string name)
    {
        var label = Label(name);
        label.TextWrapping = TextWrapping.NoWrap;
        label.MaxWidth = CenterNameWidth;
        return label;
    }

    // Whether the centre shows all of `name` for an action of `kind`: it has one short line, and an action
    // with a sign of its own shows no name at all.
    internal static bool CenterNameFits(ActionKind kind, string name)
    {
        if (CenterSign(kind) is not null) return true;
        var whole = Label(name);
        whole.TextWrapping = TextWrapping.NoWrap;
        whole.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
        return whole.DesiredSize.Width <= CenterNameWidth;
    }

    // A mouse seen from above, `height` tall: its right button lit, its outline, and the lines between the
    // buttons and under them.
    private static Canvas Mouse(double height)
    {
        var r = height * 0.32;
        var (width, buttons) = (2 * r, height * 0.42);
        var mouse = new Canvas
        {
            Width = width, Height = height, Opacity = NormalOpacity,
            HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center
        };
        var button = new StreamGeometry();
        using (var context = button.Open())
        {
            context.BeginFigure(new Point(r, 0), true, true);
            context.ArcTo(new Point(width, r), new Size(r, r), 0, false, SweepDirection.Clockwise, true, false);
            context.LineTo(new Point(width, buttons), true, false);
            context.LineTo(new Point(r, buttons), true, false);
        }
        button.Freeze();
        mouse.Children.Add(new System.Windows.Shapes.Path { Data = button, Fill = Brushes.White });
        mouse.Children.Add(new System.Windows.Shapes.Rectangle
        {
            Width = width, Height = height, RadiusX = r, RadiusY = r, Stroke = Brushes.White, StrokeThickness = 1.2
        });
        mouse.Children.Add(new Line { X1 = 0, Y1 = buttons, X2 = width, Y2 = buttons, Stroke = Brushes.White, StrokeThickness = 1.2 });
        mouse.Children.Add(new Line { X1 = r, Y1 = 0, X2 = r, Y2 = buttons, Stroke = Brushes.White, StrokeThickness = 1.2 });
        return mouse;
    }

    public static RadialVisual Draw(Canvas surface, IReadOnlyList<RadialBinding> labels,
        string centerGlyph, double centerGlyphSize)
    {
        surface.Children.Clear();
        var segments = new List<System.Windows.Shapes.Path>();
        var boxes = new List<Grid>();
        var highlightSegments = new List<System.Windows.Shapes.Path>();
        var highlightBoxes = new List<Grid>();
        var groups = new List<Canvas>();

        var normalFill = new RadialGradientBrush
        {
            Center = new Point(0.5, 0.5), GradientOrigin = new Point(0.5, 0.5), RadiusX = 0.72, RadiusY = 0.72,
            GradientStops = new GradientStopCollection
            {
                new(Color.FromArgb(232, 6, 6, 6), 0),
                new(Color.FromArgb(244, 12, 12, 12), 0.68),
                new(Color.FromArgb(238, 25, 25, 25), 1)
            }
        };
        normalFill.Freeze();

        for (var i = 0; i < 8; i++)
        {
            var start = -112.5 + i * 45;
            var group = new Canvas
            {
                Width = Size, Height = Size,
                RenderTransform = new ScaleTransform(1, 1, Cx, Cy)
            };
            groups.Add(group);
            surface.Children.Add(group);

            var geometry = RingSegment(Cx, Cy, Inner, Outer, start, start + 45);
            geometry.Freeze();
            var highlightGeometry = RoundedRingSegment(Cx, Cy, Inner, Outer, start, start + 45, 4 * Scale);
            highlightGeometry.Freeze();
            var path = new System.Windows.Shapes.Path
            {
                Data = geometry,
                Fill = normalFill,
                Stroke = SegmentStroke, StrokeThickness = 0.7,
                Opacity = NormalOpacity,
                CacheMode = new BitmapCache(HoverScale),
                Tag = i
            };
            segments.Add(path);
            group.Children.Add(path);

            var highlightPath = new System.Windows.Shapes.Path
            {
                Data = highlightGeometry, Fill = HighlightFill, Stroke = NeonStroke, StrokeThickness = 2.0,
                StrokeLineJoin = PenLineJoin.Round,
                Opacity = DormantOpacity, IsHitTestVisible = false, CacheMode = new BitmapCache(HoverScale)
            };
            highlightSegments.Add(highlightPath);
            group.Children.Add(highlightPath);

            var angle = (start + 22.5) * Math.PI / 180;
            var caption = i < labels.Count ? labels[i].Name : "Disabled";
            var text = Label(caption);
            var box = new Grid { Width = LabelBoxWidth, Height = LabelBoxHeight, Opacity = NormalOpacity, IsHitTestVisible = false, CacheMode = new BitmapCache(HoverScale) };
            box.Children.Add(text);
            Canvas.SetLeft(box, Cx + Math.Cos(angle) * LabelRadius - box.Width / 2);
            Canvas.SetTop(box, Cy + Math.Sin(angle) * LabelRadius - box.Height / 2);
            boxes.Add(box);
            group.Children.Add(box);

            var highlightText = Label(caption);
            var highlightBox = new Grid { Width = box.Width, Height = box.Height, Opacity = DormantOpacity, IsHitTestVisible = false, CacheMode = new BitmapCache(HoverScale) };
            highlightBox.Children.Add(highlightText);
            Canvas.SetLeft(highlightBox, Canvas.GetLeft(box));
            Canvas.SetTop(highlightBox, Canvas.GetTop(box));
            highlightBoxes.Add(highlightBox);
            group.Children.Add(highlightBox);
        }

        for (var i = 0; i < 8; i++)
        {
            var boundary = -112.5 + i * 45;
            foreach (var offset in new[] { -0.55, 0.55 })
            {
                var a = (boundary + offset) * Math.PI / 180;
                surface.Children.Add(new Line
                {
                    X1 = Cx + Math.Cos(a) * (Inner + 1), Y1 = Cy + Math.Sin(a) * (Inner + 1),
                    X2 = Cx + Math.Cos(a) * (Outer - 1), Y2 = Cy + Math.Sin(a) * (Outer - 1),
                    Stroke = new SolidColorBrush(Color.FromArgb(210, 92, 92, 92)), StrokeThickness = 0.75,
                    Opacity = NormalOpacity, IsHitTestVisible = false
                });
            }
        }

        var rim = new Ellipse { Width = Outer * 2, Height = Outer * 2, Stroke = new SolidColorBrush(Color.FromArgb(220, 72, 72, 72)), StrokeThickness = 1.2, Opacity = NormalOpacity, IsHitTestVisible = false };
        Canvas.SetLeft(rim, Cx - Outer); Canvas.SetTop(rim, Cy - Outer); surface.Children.Add(rim);

        // Centre field as its own group so it can highlight and animate like a
        // sector. The glyph is centred both ways inside the group.
        var centerEllipse = new Ellipse
        {
            Fill = CenterFill, Stroke = CenterStroke, StrokeThickness = 1.2, Opacity = NormalOpacity,
            HorizontalAlignment = HorizontalAlignment.Stretch, VerticalAlignment = VerticalAlignment.Stretch
        };
        FrameworkElement glyph;
        if (centerGlyph == CancelGlyph)
        {
            var crossSize = centerGlyphSize * Scale * 0.62;
            var cross = new Canvas
            {
                Width = crossSize, Height = crossSize, Opacity = NormalOpacity,
                HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center
            };
            cross.Children.Add(new Line { X1 = 0, Y1 = 0, X2 = crossSize, Y2 = crossSize, Stroke = Brushes.White, StrokeThickness = 1.5 });
            cross.Children.Add(new Line { X1 = crossSize, Y1 = 0, X2 = 0, Y2 = crossSize, Stroke = Brushes.White, StrokeThickness = 1.5 });
            glyph = cross;
        }
        else if (centerGlyph == RightClickGlyph)
        {
            glyph = Mouse(centerGlyphSize * Scale * 0.9);
        }
        else
        {
            glyph = CenterName(centerGlyph);
            glyph.Opacity = NormalOpacity;
        }
        var centerGroup = new Grid { Width = Inner * 2, Height = Inner * 2, IsHitTestVisible = false };
        centerGroup.Children.Add(centerEllipse);
        centerGroup.Children.Add(glyph);
        Canvas.SetLeft(centerGroup, Cx - Inner); Canvas.SetTop(centerGroup, Cy - Inner);
        centerGroup.RenderTransform = new ScaleTransform(1, 1, Inner, Inner);
        surface.Children.Add(centerGroup);

        return new RadialVisual
        {
            Segments = segments, Labels = boxes, HighlightSegments = highlightSegments,
            HighlightLabels = highlightBoxes, Groups = groups, NormalFill = normalFill,
            CenterGroup = centerGroup, CenterEllipse = centerEllipse, CenterGlyph = glyph
        };
    }

    public static RadialBitmapCache BuildBitmapCache(IReadOnlyList<RadialBinding> labels,
        string centerGlyph, double centerGlyphSize)
    {
        var background = RenderState(labels, centerGlyph, centerGlyphSize, -1, -1, true);
        var normals = new List<RadialBitmapTile>(9);
        var highlights = new List<RadialBitmapTile>(9);
        for (var region = 0; region < 9; region++)
        {
            normals.Add(Crop(RenderState(labels, centerGlyph, centerGlyphSize, region, -1, false)));
            highlights.Add(Crop(RenderState(labels, centerGlyph, centerGlyphSize, -1, region, false)));
        }
        return new RadialBitmapCache
        {
            Background = background, NormalRegions = normals, Highlights = highlights
        };
    }

    private static BitmapSource RenderState(IReadOnlyList<RadialBinding> labels, string centerGlyph,
        double centerGlyphSize, int isolatedNormalRegion, int highlightedRegion, bool backgroundOnly)
    {
        var surface = new Canvas { Width = Size, Height = Size, Background = Brushes.Transparent };
        var visual = Draw(surface, labels, centerGlyph, centerGlyphSize);

        foreach (var item in visual.HighlightSegments) item.Opacity = 0;
        foreach (var item in visual.HighlightLabels) item.Opacity = 0;

        if (backgroundOnly)
        {
            foreach (var group in visual.Groups) group.Opacity = 0;
            visual.CenterGroup.Opacity = 0;
        }
        else if (isolatedNormalRegion >= 0)
        {
            foreach (UIElement child in surface.Children) child.Opacity = 0;
            if (isolatedNormalRegion < 8)
            {
                visual.Groups[isolatedNormalRegion].Opacity = 1;
                visual.Segments[isolatedNormalRegion].Opacity = NormalOpacity;
                visual.Labels[isolatedNormalRegion].Opacity = NormalOpacity;
            }
            else
            {
                visual.CenterGroup.Opacity = 1;
            }
        }
        else if (highlightedRegion >= 0)
        {
            foreach (UIElement child in surface.Children) child.Opacity = 0;
            if (highlightedRegion < 8)
            {
                visual.Groups[highlightedRegion].Opacity = 1;
                visual.Segments[highlightedRegion].Opacity = 0;
                visual.Labels[highlightedRegion].Opacity = 0;
                visual.HighlightSegments[highlightedRegion].Opacity = HoverBackgroundOpacity;
                visual.HighlightLabels[highlightedRegion].Opacity = HoverOpacity;
            }
            else
            {
                visual.CenterGroup.Opacity = 1;
                visual.CenterEllipse.Fill = HighlightFill;
                visual.CenterEllipse.Stroke = NeonStroke;
                visual.CenterEllipse.StrokeThickness = 2;
                visual.CenterEllipse.Opacity = HoverBackgroundOpacity;
                visual.CenterGlyph.Opacity = HoverOpacity;
            }
        }
        surface.Measure(new Size(Size, Size));
        surface.Arrange(new Rect(0, 0, Size, Size));
        surface.UpdateLayout();
        var renderScale = HoverScale * BitmapSupersampling;
        var bitmap = new RenderTargetBitmap(
            (int)Math.Ceiling(Size * renderScale), (int)Math.Ceiling(Size * renderScale),
            96 * renderScale, 96 * renderScale, PixelFormats.Pbgra32);
        bitmap.Render(surface);
        bitmap.Freeze();
        return bitmap;
    }

    private static RadialBitmapTile Crop(BitmapSource bitmap)
    {
        var stride = bitmap.PixelWidth * 4;
        var pixels = new byte[stride * bitmap.PixelHeight];
        bitmap.CopyPixels(pixels, stride, 0);
        var minX = bitmap.PixelWidth; var minY = bitmap.PixelHeight;
        var maxX = -1; var maxY = -1;
        for (var y = 0; y < bitmap.PixelHeight; y++)
        {
            var row = y * stride;
            for (var x = 0; x < bitmap.PixelWidth; x++)
            {
                if (pixels[row + x * 4 + 3] == 0) continue;
                minX = Math.Min(minX, x); minY = Math.Min(minY, y);
                maxX = Math.Max(maxX, x); maxY = Math.Max(maxY, y);
            }
        }

        var renderScale = HoverScale * BitmapSupersampling;
        var padding = (int)Math.Ceiling(3 * renderScale);
        minX = Math.Max(0, minX - padding); minY = Math.Max(0, minY - padding);
        maxX = Math.Min(bitmap.PixelWidth - 1, maxX + padding);
        maxY = Math.Min(bitmap.PixelHeight - 1, maxY + padding);
        var rect = new Int32Rect(minX, minY, maxX - minX + 1, maxY - minY + 1);
        var cropped = new CroppedBitmap(bitmap, rect);
        cropped.Freeze();
        return new RadialBitmapTile
        {
            Source = cropped,
            Bounds = new Rect(rect.X / renderScale, rect.Y / renderScale,
                rect.Width / renderScale, rect.Height / renderScale)
        };
    }

    public static Geometry RingSegment(double cx, double cy, double inner, double outer, double start, double end)
    {
        static Point P(double cx, double cy, double r, double deg)
        {
            var a = deg * Math.PI / 180; return new Point(cx + Math.Cos(a) * r, cy + Math.Sin(a) * r);
        }
        var figure = new PathFigure { StartPoint = P(cx, cy, outer, start), IsClosed = true };
        figure.Segments.Add(new ArcSegment(P(cx, cy, outer, end), new Size(outer, outer), 0, false, SweepDirection.Clockwise, true));
        figure.Segments.Add(new LineSegment(P(cx, cy, inner, end), true));
        figure.Segments.Add(new ArcSegment(P(cx, cy, inner, start), new Size(inner, inner), 0, false, SweepDirection.Counterclockwise, true));
        return new PathGeometry([figure]);
    }

    private static Geometry RoundedRingSegment(double cx, double cy, double inner, double outer,
        double start, double end, double corner)
    {
        static Point P(double cx, double cy, double radius, double degrees)
        {
            var angle = degrees * Math.PI / 180;
            return new Point(cx + Math.Cos(angle) * radius, cy + Math.Sin(angle) * radius);
        }

        corner = Math.Clamp(corner, 0.5, Math.Min(inner * 0.35, (outer - inner) * 0.2));
        var outerAngle = corner / outer * 180 / Math.PI;
        var innerAngle = corner / inner * 180 / Math.PI;
        var figure = new PathFigure { StartPoint = P(cx, cy, outer, start + outerAngle), IsClosed = true };
        figure.Segments.Add(new ArcSegment(P(cx, cy, outer, end - outerAngle), new Size(outer, outer),
            0, false, SweepDirection.Clockwise, true));
        figure.Segments.Add(new QuadraticBezierSegment(P(cx, cy, outer, end), P(cx, cy, outer - corner, end), true));
        figure.Segments.Add(new LineSegment(P(cx, cy, inner + corner, end), true));
        figure.Segments.Add(new QuadraticBezierSegment(P(cx, cy, inner, end), P(cx, cy, inner, end - innerAngle), true));
        figure.Segments.Add(new ArcSegment(P(cx, cy, inner, start + innerAngle), new Size(inner, inner),
            0, false, SweepDirection.Counterclockwise, true));
        figure.Segments.Add(new QuadraticBezierSegment(P(cx, cy, inner, start), P(cx, cy, inner + corner, start), true));
        figure.Segments.Add(new LineSegment(P(cx, cy, outer - corner, start), true));
        figure.Segments.Add(new QuadraticBezierSegment(P(cx, cy, outer, start), P(cx, cy, outer, start + outerAngle), true));
        return new PathGeometry([figure]);
    }
}
