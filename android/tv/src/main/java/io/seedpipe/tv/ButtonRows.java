package io.seedpipe.tv;

import android.content.Context;
import android.view.View;
import android.view.ViewGroup;

/**
 * Buttons side by side that continue on another line when they outgrow the width, so none is cut
 * off or squeezed however long the labels are ({@link Wrap}). D-pad Down goes through the lines
 * and then to {@link #below}, and Up from there comes back to the last line.
 */
final class ButtonRows extends ViewGroup {
    private final int gap;
    private final int buttonHeight;
    private int[] lines = new int[0];
    private View below;

    ButtonRows(Context context, int gap, int buttonHeight) {
        super(context);
        this.gap = gap;
        this.buttonHeight = buttonHeight;
        setClipChildren(false);
    }

    void add(View button) {
        if (button.getId() == NO_ID) button.setId(View.generateViewId());
        addView(button, new LayoutParams(LayoutParams.WRAP_CONTENT, buttonHeight));
    }

    /** The view under the buttons, for D-pad focus. */
    void below(View view) {
        if (view.getId() == NO_ID) view.setId(View.generateViewId());
        below = view;
    }

    @Override
    protected void onMeasure(int widthSpec, int heightSpec) {
        int room = MeasureSpec.getMode(widthSpec) == MeasureSpec.UNSPECIFIED ? Integer.MAX_VALUE / 2 : MeasureSpec.getSize(widthSpec);
        int[] widths = new int[getChildCount()];
        for (int i = 0; i < widths.length; i++) {
            View child = getChildAt(i);
            child.measure(MeasureSpec.makeMeasureSpec(room, MeasureSpec.AT_MOST),
                    MeasureSpec.makeMeasureSpec(buttonHeight, MeasureSpec.EXACTLY));
            widths[i] = child.getMeasuredWidth();
        }
        lines = Wrap.lines(widths, gap, room);
        int count = widths.length == 0 ? 0 : lines[widths.length - 1] + 1;
        setMeasuredDimension(resolveSize(room, widthSpec), count * buttonHeight + Math.max(0, count - 1) * gap);
    }

    @Override
    protected void onLayout(boolean changed, int left, int top, int right, int bottom) {
        int x = 0;
        for (int i = 0; i < getChildCount(); i++) {
            if (i > 0 && lines[i] != lines[i - 1]) x = 0;
            View child = getChildAt(i);
            int y = lines[i] * (buttonHeight + gap);
            child.layout(x, y, x + child.getMeasuredWidth(), y + buttonHeight);
            x += child.getMeasuredWidth() + gap;
        }
        linkFocus();
    }

    /** Focus search picks whatever is nearest the button's centre; go to each line's first instead. */
    private void linkFocus() {
        int next = below == null ? NO_ID : below.getId();
        for (int end = getChildCount(); end > 0; ) {
            int start = end - 1;
            while (start > 0 && lines[start - 1] == lines[end - 1]) start--;
            for (int i = start; i < end; i++) getChildAt(i).setNextFocusDownId(next);
            if (end == getChildCount() && below != null) below.setNextFocusUpId(getChildAt(start).getId());
            next = getChildAt(start).getId();
            end = start;
        }
    }
}
